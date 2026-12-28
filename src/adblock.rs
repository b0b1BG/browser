//! Ad blocking.
//!
//! Filter lists are fetched, converted to WebKit's content-blocker JSON and
//! compiled once by `UserContentFilterStore`; the compiled blob is cached, so
//! startup only has to load it. Element-hiding rules can't go through the
//! content blocker, so they become a user stylesheet (generic rules) plus a
//! small per-domain injection on page load.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::rc::Rc;

use gtk::glib;
use webkit::prelude::*;

use crate::browser::Browser;
use crate::config;

/// The lists we fetch for `:adblock update`.
const LISTS: &[(&str, &str)] = &[
    ("easylist", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "ublock-filters",
        "https://ublockorigin.github.io/uAssets/filters/filters.txt",
    ),
];

/// Identifier the compiled list is stored under.
const FILTER_ID: &str = "ads";

/// WebKit rejects lists far beyond this, and compile time grows with it.
const MAX_RULES: usize = 100_000;

pub struct Adblock {
    store: webkit::UserContentFilterStore,
    filter: RefCell<Option<webkit::UserContentFilter>>,
    /// Element-hiding selectors that apply everywhere.
    generic_css: RefCell<String>,
    /// Element-hiding selectors keyed by the domain they belong to.
    domain_css: RefCell<HashMap<String, String>>,
    /// Hosts the user has switched blocking off for.
    allowlist: RefCell<BTreeSet<String>>,
    busy: Cell<bool>,
}

impl Adblock {
    pub fn new() -> Self {
        let dir = config::cache_dir().join("filters");
        let _ = std::fs::create_dir_all(&dir);
        Self {
            store: webkit::UserContentFilterStore::new(&dir.display().to_string()),
            filter: RefCell::new(None),
            generic_css: RefCell::new(String::new()),
            domain_css: RefCell::new(HashMap::new()),
            allowlist: RefCell::new(read_allowlist()),
            busy: Cell::new(false),
        }
    }
}

impl Default for Adblock {
    fn default() -> Self {
        Self::new()
    }
}

/// Load whatever was cached by a previous run. Nothing is fetched here — a
/// cold start should not wait on the network.
pub fn init(browser: &Rc<Browser>) {
    let (generic, domains) = read_cosmetic_cache();
    *browser.adblock.generic_css.borrow_mut() = generic;
    *browser.adblock.domain_css.borrow_mut() = domains;
    browser.refresh_user_scripts();

    let b = browser.clone();
    glib::MainContext::default().spawn_local(async move {
        match b.adblock.store.load_future(FILTER_ID).await {
            Ok(filter) => {
                b.content.add_filter(&filter);
                *b.adblock.filter.borrow_mut() = Some(filter);
            }
            // No cache yet: the user runs `:adblock update` once.
            Err(_) => b.echo_notice("adblock: no filters compiled yet — run :adblock update"),
        }
    });
}

/// `:adblock [update|on|off|toggle|status]`.
pub fn command(browser: &Rc<Browser>, args: &str) -> Result<(), String> {
    match args.trim() {
        "update" => {
            update(browser, true);
            Ok(())
        }
        "recompile" => {
            update(browser, false);
            Ok(())
        }
        "off" => set_site(browser, false),
        "on" => set_site(browser, true),
        "" | "toggle" => {
            let host = current_host(browser).ok_or("adblock: no site")?;
            let blocked = !browser.adblock.allowlist.borrow().contains(&host);
            set_site(browser, !blocked)
        }
        "status" => {
            let host = current_host(browser).unwrap_or_default();
            let on = !browser.adblock.allowlist.borrow().contains(&host);
            let rules = browser.adblock.filter.borrow().is_some();
            browser.echo(&format!(
                "adblock: {} on {host} (filters {})",
                if on { "on" } else { "off" },
                if rules { "loaded" } else { "missing" }
            ));
            Ok(())
        }
        other => Err(format!("adblock: unknown action {other}")),
    }
}

/// Per-site toggle. WebKit's `ignore-previous-rules` only works inside the
/// list that defines it, so switching a site off means recompiling — cheap,
/// because the raw lists are cached on disk.
fn set_site(browser: &Rc<Browser>, blocked: bool) -> Result<(), String> {
    let host = current_host(browser).ok_or("adblock: no site")?;
    {
        let mut allowlist = browser.adblock.allowlist.borrow_mut();
        if blocked {
            allowlist.remove(&host);
        } else {
            allowlist.insert(host.clone());
        }
        write_allowlist(&allowlist);
    }
    browser.refresh_user_scripts();
    browser.echo(&format!(
        "adblock: {} on {host} — recompiling",
        if blocked { "on" } else { "off" }
    ));
    update(browser, false);
    Ok(())
}

fn current_host(browser: &Rc<Browser>) -> Option<String> {
    let uri = browser.tabs.active()?.uri();
    host_of(&uri)
}

pub fn host_of(uri: &str) -> Option<String> {
    glib::Uri::parse(uri, glib::UriFlags::NONE)
        .ok()?
        .host()
        .map(|h| h.trim_start_matches("www.").to_string())
}

/// Fetch (or reuse) the raw lists, convert them and compile.
fn update(browser: &Rc<Browser>, fetch: bool) {
    if browser.adblock.busy.get() {
        browser.echo("adblock: already working");
        return;
    }
    browser.adblock.busy.set(true);
    browser.echo("adblock: fetching lists…");

    let b = browser.clone();
    glib::MainContext::default().spawn_local(async move {
        let mut sources = Vec::new();
        for (name, url) in LISTS {
            let path = config::cache_dir().join(format!("{name}.txt"));
            if fetch || !path.exists() {
                match download(url).await {
                    Ok(text) => {
                        let _ = std::fs::write(&path, &text);
                        sources.push(text);
                    }
                    Err(error) => {
                        b.echo_error(&format!("adblock: {name}: {error}"));
                        // A stale copy still beats no copy.
                        if let Ok(text) = std::fs::read_to_string(&path) {
                            sources.push(text);
                        }
                    }
                }
            } else if let Ok(text) = std::fs::read_to_string(&path) {
                sources.push(text);
            }
        }

        if sources.is_empty() {
            b.adblock.busy.set(false);
            b.echo_error("adblock: no filter lists available");
            return;
        }

        b.echo("adblock: converting…");
        let mut rules = Vec::new();
        let mut generic: Vec<String> = Vec::new();
        let mut domains: HashMap<String, String> = HashMap::new();
        for text in &sources {
            convert(text, &mut rules, &mut generic, &mut domains);
        }
        generic.sort_unstable();
        generic.dedup();
        let generic = cosmetic_css(&generic);
        // The lists overlap heavily; dedup before the cap so we keep breadth.
        let mut seen = std::collections::HashSet::new();
        rules.retain(|rule| seen.insert(rule.clone()));
        rules.truncate(MAX_RULES);

        // One last rule turns everything off on allowlisted hosts.
        let allowlist: Vec<String> = b
            .adblock
            .allowlist
            .borrow()
            .iter()
            .map(|h| format!("*{h}"))
            .collect();
        if !allowlist.is_empty() {
            rules.push(format!(
                r#"{{"trigger":{{"url-filter":".*","if-domain":[{}]}},"action":{{"type":"ignore-previous-rules"}}}}"#,
                allowlist
                    .iter()
                    .map(|d| json_string(d))
                    .collect::<Vec<_>>()
                    .join(",")
            ));
        }

        let count = rules.len();
        let json = format!("[{}]", rules.join(","));
        write_cosmetic_cache(&generic, &domains);
        *b.adblock.generic_css.borrow_mut() = generic;
        *b.adblock.domain_css.borrow_mut() = domains;
        b.refresh_user_scripts();

        b.echo(&format!("adblock: compiling {count} rules…"));
        let bytes = glib::Bytes::from_owned(json.into_bytes());
        match b.adblock.store.save_future(FILTER_ID, &bytes).await {
            Ok(filter) => {
                if let Some(old) = b.adblock.filter.borrow_mut().take() {
                    b.content.remove_filter(&old);
                }
                b.content.add_filter(&filter);
                *b.adblock.filter.borrow_mut() = Some(filter);
                b.echo(&format!("adblock: {count} rules active"));
            }
            Err(error) => b.echo_error(&format!("adblock: compile failed: {error}")),
        }
        b.adblock.busy.set(false);
    });
}

async fn download(url: &str) -> Result<String, glib::Error> {
    let session = webkit::soup::Session::new();
    let message = webkit::soup::Message::new("GET", url)
        .map_err(|e| glib::Error::new(glib::FileError::Inval, &e.message))?;
    let bytes = session
        .send_and_read_future(&message, glib::Priority::DEFAULT)
        .await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

// ---- cosmetic rules ---------------------------------------------------------

/// Generic element-hiding goes in one stylesheet, with allowlisted hosts in
/// the block list so the toggle covers cosmetics too. Installation is driven
/// by the browser, which owns the one path that rebuilds injected content.
pub fn install_stylesheet(browser: &Rc<Browser>) {
    let css = browser.adblock.generic_css.borrow();
    if css.is_empty() {
        return;
    }
    let blocked: Vec<String> = browser
        .adblock
        .allowlist
        .borrow()
        .iter()
        .map(|h| format!("*://*.{h}/*"))
        .collect();
    let block_list: Vec<&str> = blocked.iter().map(String::as_str).collect();
    let frames = if browser.config.borrow().adblock_all_frames {
        webkit::UserContentInjectedFrames::AllFrames
    } else {
        webkit::UserContentInjectedFrames::TopFrame
    };
    let sheet = webkit::UserStyleSheet::new(
        &css,
        frames,
        webkit::UserStyleLevel::User,
        &[],
        &block_list,
    );
    browser.content.add_style_sheet(&sheet);
}

/// Domain-specific hiding rules, injected when the page commits.
pub fn on_load(browser: &Rc<Browser>, view: &webkit::WebView, uri: &str) {
    let Some(host) = host_of(uri) else {
        return;
    };
    if browser.adblock.allowlist.borrow().contains(&host) {
        return;
    }
    let map = browser.adblock.domain_css.borrow();
    // `ads.example.com` should also get `example.com`'s rules.
    let mut css = String::new();
    let mut suffix = host.as_str();
    loop {
        if let Some(rules) = map.get(suffix) {
            css.push_str(rules);
        }
        match suffix.split_once('.') {
            Some((_, rest)) if rest.contains('.') => suffix = rest,
            _ => break,
        }
    }
    if css.is_empty() {
        return;
    }
    let script = format!(
        "(() => {{ const s = document.createElement('style'); s.textContent = {}; \
         (document.head || document.documentElement).appendChild(s); }})()",
        json_string(&css)
    );
    view.evaluate_javascript(&script, None, None, gtk::gio::Cancellable::NONE, |_| {});
}

// ---- filter list conversion -------------------------------------------------

/// Turn one filter list into content-blocker rules and element-hiding CSS.
fn convert(
    text: &str,
    rules: &mut Vec<String>,
    generic: &mut Vec<String>,
    domains: &mut HashMap<String, String>,
) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
            continue;
        }
        if let Some((scope, selector)) = split_cosmetic(line) {
            if selector.is_empty() {
                continue;
            }
            match scope {
                None => generic.push(selector.to_string()),
                Some(hosts) => {
                    for host in hosts.split(',') {
                        let host = host.trim().trim_start_matches("www.");
                        // `~domain` exceptions aren't expressible here.
                        if host.is_empty() || host.starts_with('~') {
                            continue;
                        }
                        let entry = domains.entry(host.to_string()).or_default();
                        entry.push_str(selector);
                        entry.push_str("{display:none !important}\n");
                    }
                }
            }
            continue;
        }
        if let Some(rule) = network_rule(line) {
            rules.push(rule);
        }
    }
}

/// CSS drops a whole rule if any selector in it fails to parse, and filter
/// lists always contain a few WebKit won't take — so hide in small groups.
const SELECTORS_PER_RULE: usize = 50;

fn cosmetic_css(selectors: &[String]) -> String {
    let mut out = String::new();
    for chunk in selectors.chunks(SELECTORS_PER_RULE) {
        out.push_str(&chunk.join(","));
        out.push_str("{display:none !important}\n");
    }
    out
}

/// `##sel` → generic, `a.com,b.com##sel` → scoped. Returns `None` for
/// anything that isn't an element-hiding rule we can express in CSS.
fn split_cosmetic(line: &str) -> Option<(Option<&str>, &str)> {
    // Unsupported variants: exceptions (#@#), procedural (#?#), styles (#$#).
    for marker in ["#@#", "#?#", "#$#", "#%#"] {
        if line.contains(marker) {
            return Some((None, ""));
        }
    }
    let index = line.find("##")?;
    let selector = &line[index + 2..];
    if selector.is_empty() || selector.contains(":has(") || selector.contains(":-abp") {
        return Some((None, ""));
    }
    if index == 0 {
        Some((None, selector))
    } else {
        Some((Some(&line[..index]), selector))
    }
}

/// Convert one network rule. Anything we can't express exactly is dropped —
/// a wrong rule is worse than a missing one.
fn network_rule(line: &str) -> Option<String> {
    let (body, exception) = match line.strip_prefix("@@") {
        Some(rest) => (rest, true),
        None => (line, false),
    };
    // Element-hiding markers already handled; a bare `#` here means a URL part.
    let (pattern, options) = match body.split_once('$') {
        Some((p, o)) => (p, Some(o)),
        None => (body, None),
    };
    if pattern.is_empty() {
        return None;
    }
    // Regex-literal filters are rare and WebKit's dialect differs; skip them.
    if pattern.starts_with('/') && pattern.ends_with('/') {
        return None;
    }

    let url_filter = url_filter(pattern)?;
    let mut triggers = vec![format!("\"url-filter\":{}", json_string(&url_filter))];
    let mut resource_types: Vec<&str> = Vec::new();
    let mut if_domain: Vec<String> = Vec::new();
    let mut unless_domain: Vec<String> = Vec::new();
    let mut load_type: Option<&str> = None;
    let mut case_sensitive = false;

    for option in options.unwrap_or("").split(',').filter(|o| !o.is_empty()) {
        let (option, negated) = match option.strip_prefix('~') {
            Some(rest) => (rest, true),
            None => (option, false),
        };
        match option {
            "third-party" => load_type = Some(if negated { "first-party" } else { "third-party" }),
            "match-case" => case_sensitive = true,
            "document" if exception => resource_types.push("document"),
            "script" => resource_types.push("script"),
            "image" => resource_types.push("image"),
            "stylesheet" => resource_types.push("style-sheet"),
            "font" => resource_types.push("font"),
            "media" => resource_types.push("media"),
            "popup" => resource_types.push("popup"),
            "subdocument" => resource_types.push("document"),
            "xmlhttprequest" | "websocket" | "ping" | "beacon" | "other" => {
                resource_types.push("raw")
            }
            _ if option.starts_with("domain=") => {
                for domain in option["domain=".len()..].split('|') {
                    match domain.strip_prefix('~') {
                        Some(d) if !d.is_empty() => unless_domain.push(format!("*{d}")),
                        None if !domain.is_empty() => if_domain.push(format!("*{domain}")),
                        _ => {}
                    }
                }
            }
            // Rewriting, CSP injection, scriptlets and the rest have no
            // content-blocker equivalent.
            _ => return None,
        }
    }

    resource_types.sort_unstable();
    resource_types.dedup();
    if !resource_types.is_empty() {
        triggers.push(format!(
            "\"resource-type\":[{}]",
            resource_types
                .iter()
                .map(|t| json_string(t))
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    if let Some(load_type) = load_type {
        triggers.push(format!("\"load-type\":[{}]", json_string(load_type)));
    }
    if !if_domain.is_empty() {
        triggers.push(format!("\"if-domain\":[{}]", join_strings(&if_domain)));
    }
    if !unless_domain.is_empty() {
        triggers.push(format!(
            "\"unless-domain\":[{}]",
            join_strings(&unless_domain)
        ));
    }
    if case_sensitive {
        triggers.push("\"url-filter-is-case-sensitive\":true".to_string());
    }

    let action = if exception {
        "ignore-previous-rules"
    } else {
        "block"
    };
    Some(format!(
        r#"{{"trigger":{{{}}},"action":{{"type":"{action}"}}}}"#,
        triggers.join(",")
    ))
}

/// Adblock pattern → the limited regex WebKit's content blocker accepts.
fn url_filter(pattern: &str) -> Option<String> {
    let mut rest = pattern;
    let mut out = String::new();

    if let Some(stripped) = rest.strip_prefix("||") {
        // Domain anchor: match the host or any subdomain of it.
        out.push_str("^[^:]+://+([^:/?#]+\\.)?");
        rest = stripped;
    } else if let Some(stripped) = rest.strip_prefix('|') {
        out.push('^');
        rest = stripped;
    }
    let mut anchor_end = false;
    if let Some(stripped) = rest.strip_suffix('|') {
        anchor_end = true;
        rest = stripped;
    }
    if rest.is_empty() {
        return None;
    }

    for c in rest.chars() {
        match c {
            '*' => out.push_str(".*"),
            // A separator is anything that isn't part of a name.
            '^' => out.push_str("[/:?=&]"),
            '.' | '+' | '?' | '$' | '{' | '}' | '(' | ')' | '[' | ']' | '\\' | '|' => {
                out.push('\\');
                out.push(c);
            }
            c if c.is_ascii_graphic() || c == ' ' => out.push(c),
            // WebKit wants ASCII patterns; punycode would be a guess.
            _ => return None,
        }
    }
    if anchor_end {
        out.push('$');
    }
    // A filter that matches everything would block the whole web.
    if out == ".*" || out.is_empty() {
        return None;
    }
    Some(out)
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn join_strings(values: &[String]) -> String {
    values
        .iter()
        .map(|v| json_string(v))
        .collect::<Vec<_>>()
        .join(",")
}

// ---- on-disk caches -----------------------------------------------------------

fn allowlist_path() -> PathBuf {
    config::data_dir().join("adblock-allowlist")
}

fn read_allowlist() -> BTreeSet<String> {
    std::fs::read_to_string(allowlist_path())
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect()
}

fn write_allowlist(hosts: &BTreeSet<String>) {
    let _ = std::fs::create_dir_all(config::data_dir());
    let _ = std::fs::write(
        allowlist_path(),
        hosts.iter().cloned().collect::<Vec<_>>().join("\n"),
    );
}

fn cosmetic_paths() -> (PathBuf, PathBuf) {
    let dir = config::cache_dir();
    (dir.join("cosmetic.css"), dir.join("cosmetic-domains.txt"))
}

fn read_cosmetic_cache() -> (String, HashMap<String, String>) {
    let (generic_path, domains_path) = cosmetic_paths();
    let generic = std::fs::read_to_string(generic_path).unwrap_or_default();
    let mut domains = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(domains_path) {
        for line in text.lines() {
            if let Some((host, css)) = line.split_once('\t') {
                domains.insert(host.to_string(), css.replace("\\n", "\n"));
            }
        }
    }
    (generic, domains)
}

fn write_cosmetic_cache(generic: &str, domains: &HashMap<String, String>) {
    let (generic_path, domains_path) = cosmetic_paths();
    let _ = std::fs::create_dir_all(config::cache_dir());
    let _ = std::fs::write(generic_path, generic);
    let mut out = String::new();
    for (host, css) in domains {
        out.push_str(host);
        out.push('\t');
        out.push_str(&css.replace('\n', "\\n"));
        out.push('\n');
    }
    let _ = std::fs::write(domains_path, out);
}

// ---- YouTube ------------------------------------------------------------------

/// Where the YouTube rules apply. Embeds run in a youtube-nocookie or
/// youtube.com iframe, so the rules go into every frame on these hosts.
const YOUTUBE_HOSTS: &[&str] = &[
    "*://*.youtube.com/*",
    "*://*.youtube-nocookie.com/*",
];

/// YouTube serves its ads from its own domain and inside the same player
/// response as the video, so the network blocker cannot see them. This does
/// what uBlock's scriptlets do: strip the ad fields out of player responses
/// before the player reads them, and, should an ad still start, mute it, jump
/// to its end and press Skip, then put the volume back.
const YOUTUBE_JS: &str = r#"
(() => {
  if (window.__browserYoutubeAds) return;
  window.__browserYoutubeAds = true;

  const AD_KEYS = ['adPlacements', 'adSlots', 'playerAds', 'adBreakHeartbeatParams'];
  const prune = (value) => {
    if (Array.isArray(value)) { value.forEach(prune); return value; }
    if (!value || typeof value !== 'object') return value;
    for (const key of AD_KEYS) if (key in value) delete value[key];
    if (value.playerResponse) prune(value.playerResponse);
    return value;
  };

  // The first player response is inline in the page as `var ytInitialPlayerResponse = {…}`.
  let initial;
  try {
    Object.defineProperty(window, 'ytInitialPlayerResponse', {
      configurable: true,
      get: () => initial,
      set: (value) => { initial = prune(value); },
    });
  } catch (e) {}

  // Later ones (navigating between videos) arrive through fetch or XHR.
  const parse = JSON.parse;
  JSON.parse = function () { return prune(parse.apply(this, arguments)); };
  const json = Response.prototype.json;
  Response.prototype.json = function () { return json.apply(this, arguments).then(prune); };

  // Fallback for ads that still get through.
  let saved = null;
  const tick = () => {
    const player = document.querySelector('.html5-video-player');
    const video = player && player.querySelector('video');
    if (player && video && player.classList.contains('ad-showing')) {
      if (!saved) saved = { muted: video.muted };
      video.muted = true;
      if (isFinite(video.duration) && video.duration > 0 && video.currentTime < video.duration - 0.2) {
        video.currentTime = video.duration - 0.1;
      }
      document.querySelectorAll(
        '.ytp-skip-ad-button, .ytp-ad-skip-button, .ytp-ad-skip-button-modern, .ytp-ad-skip-button-slot button'
      ).forEach((button) => button.click());
    } else if (saved && video) {
      video.muted = saved.muted;
      saved = null;
    }
    // The "ad blockers are not allowed" dialog: remove it and keep playing.
    const enforcement = document.querySelector('ytd-enforcement-message-view-model');
    if (enforcement) {
      (enforcement.closest('tp-yt-paper-dialog') || enforcement).remove();
      document.querySelectorAll('tp-yt-iron-overlay-backdrop').forEach((el) => el.remove());
      const main = document.querySelector('video');
      if (main && main.paused) main.play().catch(() => {});
    }
  };
  setInterval(tick, 250);
})();
"#;

/// Ad slots in the feed, search results, the watch page and the player.
const YOUTUBE_CSS: &str = "
#masthead-ad, #player-ads, ytd-ad-slot-renderer, ytd-in-feed-ad-layout-renderer,
ytd-banner-promo-renderer, ytd-promoted-sparkles-web-renderer, ytd-promoted-video-renderer,
ytd-display-ad-renderer, ytd-statement-banner-renderer, ytd-companion-slot-renderer,
ytd-action-companion-ad-renderer, ytd-player-legacy-desktop-watch-ads-renderer,
ytd-merch-shelf-renderer, ytd-engagement-panel-section-list-renderer[target-id='engagement-panel-ads'],
ytd-rich-item-renderer:has(ytd-ad-slot-renderer), ytd-rich-section-renderer:has(ytd-statement-banner-renderer),
.ytp-ad-overlay-container, .ytp-ad-image-overlay, .ytp-suggested-action, .ytp-ad-message-container,
ytm-promoted-sparkles-web-renderer, ytm-companion-ad-renderer, ad-slot-renderer
{ display: none !important; }
";

/// Install the YouTube rules, unless blocking is switched off for YouTube.
pub fn install_youtube(browser: &Rc<Browser>) {
    if browser.adblock.allowlist.borrow().contains("youtube.com") {
        return;
    }
    browser.content.add_script(&webkit::UserScript::new(
        YOUTUBE_JS,
        webkit::UserContentInjectedFrames::AllFrames,
        webkit::UserScriptInjectionTime::Start,
        YOUTUBE_HOSTS,
        &[],
    ));
    browser.content.add_style_sheet(&webkit::UserStyleSheet::new(
        YOUTUBE_CSS,
        webkit::UserContentInjectedFrames::AllFrames,
        webkit::UserStyleLevel::User,
        YOUTUBE_HOSTS,
        &[],
    ));
}
