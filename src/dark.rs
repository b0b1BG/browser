//! Dark mode.
//!
//! First, pages are asked for their own dark theme: `colorscheme dark` makes
//! WebKit answer `prefers-color-scheme: dark`, which costs nothing and is how
//! Google, GitHub, Wikipedia, YouTube and most large sites go dark.
//!
//! Then, for pages that are still light, two engines: a CSS invert that works
//! offline, and Dark Reader (MIT), which looks far better but has to be
//! downloaded once. Neither touches a page that is already dark — inverting
//! one is what used to turn Google white. Both are per-site switchable through
//! an allowlist of hosts that stay untouched.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::glib;

use crate::browser::Browser;
use crate::config;

/// Chrome theming: the sidebar, status line and command line.
const GTK_CSS: &str = "
.sidebar { background: #16181a; }
.tabs { background: transparent; color: #c5c8c6; }
.tabs row:selected, .tabs > child:selected { background: #2d3133; color: #ffffff; }
.tab-row { padding: 4px 6px; }
.statusbar { background: #16181a; padding: 2px 6px; }
.statusline { color: #c5c8c6; font-family: monospace; font-size: 11px; }
.statusline.error { color: #ff6b6b; }
.cmdline { background: #16181a; color: #e8e8e8; font-family: monospace; border-radius: 0; }
.completions { background: #16181a; color: #c5c8c6; font-family: monospace; font-size: 12px; }
.completions row:selected { background: #2d3133; color: #ffffff; }
.completion-row { padding: 2px 8px; }
.dim { color: #8a8f93; }
";

/// Invert everything, then invert media back so photos stay photos. Keyed on
/// an attribute the detection script sets, so a page that is already dark is
/// never inverted. SVG is left alone: it is mostly monochrome icons, which
/// should flip with the text around them.
const INVERT_CSS: &str = "
html[data-browser-dark] {
  filter: invert(1) hue-rotate(180deg) !important;
  background-color: #ffffff !important;
}
html[data-browser-dark] :is(img:not(picture img), picture, video, canvas, iframe, embed, object,
  [style*='background-image'], [data-dark-keep]) {
  filter: invert(1) hue-rotate(180deg) !important;
}
";

/// Decides, once the document is parsed, whether the page is light enough to
/// need darkening, then switches the engine on. `__ENGINE__` is replaced with
/// `invert` or `reader`.
const DETECT_JS: &str = r#"
(() => {
  if (window.__browserDarkDetect) return;
  window.__browserDarkDetect = true;
  const engine = '__ENGINE__';
  const rgb = (value) => {
    const m = /rgba?\(([^)]+)\)/.exec(value || '');
    if (!m) return null;
    const p = m[1].split(/[\s,\/]+/).filter(Boolean).map(Number);
    if (p.length > 3 && p[3] < 0.5) return null;
    return p;
  };
  const luminance = ([r, g, b]) => {
    const f = (v) => { v /= 255; return v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
  };
  const isDark = () => {
    for (const el of [document.body, document.documentElement]) {
      if (!el) continue;
      const c = rgb(getComputedStyle(el).backgroundColor);
      if (c) return luminance(c) < 0.2;
    }
    // Nothing painted, so the canvas colour shows: dark only when the page
    // opted into it through `color-scheme` and we asked for dark.
    const scheme = getComputedStyle(document.documentElement).colorScheme || '';
    return /dark/.test(scheme) && matchMedia('(prefers-color-scheme: dark)').matches;
  };
  let applied = false;
  const apply = () => {
    applied = true;
    if (engine === 'invert') {
      document.documentElement.setAttribute('data-browser-dark', '');
    } else if (window.DarkReader) {
      try { DarkReader.enable({ brightness: 100, contrast: 90, sepia: 5 }); } catch (e) {}
    }
  };
  const check = () => { if (!applied && document.body && !isDark()) apply(); };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', check, { once: true });
  } else {
    check();
  }
  // Pages that only get their background late are still caught.
  window.addEventListener('load', () => setTimeout(check, 300), { once: true });
})();
"#;

/// Where Dark Reader is fetched from; it is cached in the data directory.
const DARKREADER_URL: &str = "https://unpkg.com/darkreader@4/darkreader.js";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Off,
    /// CSS filter inversion — always available.
    Invert,
    /// Dark Reader, if it has been downloaded.
    Reader,
}

impl Engine {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "off" | "false" => Ok(Engine::Off),
            "invert" | "on" | "true" => Ok(Engine::Invert),
            "reader" | "darkreader" => Ok(Engine::Reader),
            other => Err(format!("dark: expected off|invert|reader, got {other}")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Engine::Off => "off",
            Engine::Invert => "invert",
            Engine::Reader => "reader",
        }
    }
}

pub struct Dark {
    /// Hosts that stay in their original colours.
    allowlist: RefCell<BTreeSet<String>>,
    /// Dark Reader's source, once downloaded.
    reader_js: RefCell<Option<String>>,
}

impl Dark {
    pub fn new() -> Self {
        Self {
            allowlist: RefCell::new(read_allowlist()),
            reader_js: RefCell::new(std::fs::read_to_string(reader_path()).ok()),
        }
    }
}

impl Default for Dark {
    fn default() -> Self {
        Self::new()
    }
}

/// `scheme` is what pages are told through `prefers-color-scheme`. WebKitGTK
/// reads it from GTK's `gtk-interface-color-scheme` (the old prefer-dark flag
/// no longer reaches pages), so GTK's own widgets follow it too; the sidebar,
/// status line and command line keep their dark CSS either way.
pub fn apply_color_scheme(scheme: ColorScheme) {
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_interface_color_scheme(match scheme {
            ColorScheme::Dark => gtk::InterfaceColorScheme::Dark,
            ColorScheme::Light => gtk::InterfaceColorScheme::Light,
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorScheme {
    Dark,
    Light,
}

impl ColorScheme {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "dark" => Ok(ColorScheme::Dark),
            "light" => Ok(ColorScheme::Light),
            other => Err(format!("colorscheme: expected dark|light, got {other}")),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            ColorScheme::Dark => "dark",
            ColorScheme::Light => "light",
        }
    }
}

pub fn apply_gtk_theme() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(GTK_CSS);
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

/// Add whatever the current engine needs. Called from the browser's single
/// script-installation path, so it survives every other `:set`.
pub fn install(browser: &Rc<Browser>) {
    let engine = browser.config.borrow().dark;
    if engine == Engine::Off {
        return;
    }
    let blocked: Vec<String> = browser
        .dark
        .allowlist
        .borrow()
        .iter()
        .flat_map(|h| [format!("*://{h}/*"), format!("*://*.{h}/*")])
        .collect();
    let block_list: Vec<&str> = blocked.iter().map(String::as_str).collect();

    let script = |code: &str| {
        webkit::UserScript::new(
            code,
            webkit::UserContentInjectedFrames::TopFrame,
            webkit::UserScriptInjectionTime::Start,
            &[],
            &block_list,
        )
    };
    match engine {
        Engine::Invert => {
            let sheet = webkit::UserStyleSheet::new(
                INVERT_CSS,
                webkit::UserContentInjectedFrames::TopFrame,
                webkit::UserStyleLevel::User,
                &[],
                &block_list,
            );
            browser.content.add_style_sheet(&sheet);
        }
        Engine::Reader => {
            let Some(source) = browser.dark.reader_js.borrow().clone() else {
                browser.echo("dark: run :darkmode update to download Dark Reader");
                return;
            };
            browser.content.add_script(&script(&source));
        }
        Engine::Off => return,
    }
    browser
        .content
        .add_script(&script(&DETECT_JS.replace("__ENGINE__", engine.name())));
}

/// `:darkmode [on|off|toggle|invert|reader|update]`.
pub fn command(browser: &Rc<Browser>, args: &str) -> Result<(), String> {
    match args.trim() {
        "update" => {
            download_reader(browser);
            Ok(())
        }
        "" | "toggle" => {
            let host = current_host(browser).ok_or("darkmode: no site")?;
            let dark = !browser.dark.allowlist.borrow().contains(&host);
            set_site(browser, !dark)
        }
        "off" => set_site(browser, false),
        "on" => set_site(browser, true),
        "status" => {
            let host = current_host(browser).unwrap_or_default();
            let on = !browser.dark.allowlist.borrow().contains(&host);
            let engine = browser.config.borrow().dark.name();
            browser.echo(&format!(
                "darkmode: {engine}, {} on {host}",
                if on { "on" } else { "off" }
            ));
            Ok(())
        }
        other => {
            // `:darkmode invert|reader` switches engine globally.
            let engine = Engine::parse(other)?;
            browser.config.borrow_mut().dark = engine;
            browser.refresh_user_scripts();
            browser.reload_all();
            browser.echo(&format!("darkmode: {}", engine.name()));
            Ok(())
        }
    }
}

/// Per-site toggle: add or remove this host from the allowlist.
fn set_site(browser: &Rc<Browser>, dark: bool) -> Result<(), String> {
    let host = current_host(browser).ok_or("darkmode: no site")?;
    {
        let mut allowlist = browser.dark.allowlist.borrow_mut();
        if dark {
            allowlist.remove(&host);
        } else {
            allowlist.insert(host.clone());
        }
        write_allowlist(&allowlist);
    }
    browser.refresh_user_scripts();
    browser.reload_all();
    browser.echo(&format!(
        "darkmode: {} on {host}",
        if dark { "on" } else { "off" }
    ));
    Ok(())
}

fn current_host(browser: &Rc<Browser>) -> Option<String> {
    crate::adblock::host_of(&browser.tabs.active()?.uri())
}

fn download_reader(browser: &Rc<Browser>) {
    browser.echo("darkmode: downloading Dark Reader…");
    let b = browser.clone();
    glib::MainContext::default().spawn_local(async move {
        match fetch(DARKREADER_URL).await {
            Ok(source) => {
                let _ = std::fs::create_dir_all(config::data_dir());
                let _ = std::fs::write(reader_path(), &source);
                *b.dark.reader_js.borrow_mut() = Some(source);
                b.config.borrow_mut().dark = Engine::Reader;
                b.refresh_user_scripts();
                b.reload_all();
                b.echo("darkmode: Dark Reader installed");
            }
            Err(error) => b.echo_error(&format!("darkmode: download failed: {error}")),
        }
    });
}

async fn fetch(url: &str) -> Result<String, glib::Error> {
    let session = webkit::soup::Session::new();
    let message = webkit::soup::Message::new("GET", url)
        .map_err(|e| glib::Error::new(glib::FileError::Inval, &e.message))?;
    let bytes = webkit::prelude::SessionExt::send_and_read_future(
        &session,
        &message,
        glib::Priority::DEFAULT,
    )
    .await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn reader_path() -> PathBuf {
    config::data_dir().join("darkreader.js")
}

fn allowlist_path() -> PathBuf {
    config::data_dir().join("dark-allowlist")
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
