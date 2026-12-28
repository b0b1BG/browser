//! Ex commands. One parser serves the rc file, the command line and every
//! key binding, so `bind j scrollline 10` and `:scrollline 10` take the same
//! path.

use std::rc::Rc;

use gtk::prelude::*;
use webkit::prelude::*;

use crate::browser::{Browser, OpenIn};
use crate::input::Mode;

/// Every command name, for command-line completion.
pub const COMMANDS: &[&str] = &[
    "adblock", "back", "bgopen", "bind", "bookmark", "buffer", "clearcache", "clipboard", "darkmode", "find",
    "findnext", "findprev", "focusinput", "forward", "hint", "home", "mode", "nohlsearch", "open", "qall",
    "quit", "reload", "reloadhard", "scrollline", "scrollpage", "scrollpx", "scrollto",
    "set", "sidebarfocus", "source", "stop", "tabclose", "tabgoto", "tabmove", "tabnext",
    "tabopen", "tabprev", "togglesidebar", "unbind", "undo", "winopen", "zoom",
];

/// Commands whose argument is a URL.
pub const URL_COMMANDS: &[&str] = &["open", "o", "tabopen", "t", "bgopen", "winopen", "w"];

/// Run one command line. `count` is the `5` in `5j`, if any.
pub fn execute(browser: &Rc<Browser>, line: &str, count: Option<u32>) {
    let line = line.trim();
    if line.is_empty() || line.starts_with('"') || line.starts_with('#') {
        return;
    }
    let (name, rest) = split(line);
    if let Err(message) = dispatch(browser, name, rest, count) {
        browser.echo_error(&message);
    }
}

/// Cut a trailing `" comment` off an rc line. Only the rc file has these: on
/// the command line a quote is part of what you are searching for.
fn strip_comment(line: &str) -> &str {
    let line = line.trim();
    if line.starts_with(['"', '#']) {
        return "";
    }
    // `bind " …` binds the quote key.
    let (name, rest) = split(line);
    let from = if matches!(name, "bind" | "unbind") {
        line.len() - split(rest).1.len()
    } else {
        name.len()
    };
    // A quote standing on its own; `"like this"` is text.
    let comment = line[from..].match_indices('"').find(|(i, _)| {
        let at = from + i;
        line[..at].ends_with(char::is_whitespace)
            && !line[at + 1..].starts_with(|c: char| !c.is_whitespace())
    });
    match comment {
        Some((i, _)) => line[..from + i].trim_end(),
        None => line,
    }
}

fn split(line: &str) -> (&str, &str) {
    match line.find(char::is_whitespace) {
        Some(i) => (&line[..i], line[i..].trim_start()),
        None => (line, ""),
    }
}

fn dispatch(
    browser: &Rc<Browser>,
    name: &str,
    args: &str,
    count: Option<u32>,
) -> Result<(), String> {
    let n = count.unwrap_or(1) as f64;

    match name {
        // ---- scrolling -------------------------------------------------
        "scrollline" => {
            let px = number(args, 3.0)? * n * 40.0;
            browser.eval_js(&scroll_js(&format!("by(0, {px}, {})", smooth(browser)), &format!("scrollBy(0, {px})")));
        }
        "scrollpx" => {
            let px: f64 = number(args, 40.0)? * n;
            browser.eval_js(&scroll_js(&format!("by({px}, 0, {})", smooth(browser)), &format!("scrollBy({px}, 0)")));
        }
        "scrollpage" => {
            let pages: f64 = number(args, 0.5)? * n;
            browser.eval_js(&scroll_js(
                &format!("page({pages}, {})", smooth(browser)),
                &format!("scrollBy(0, innerHeight * {pages})"),
            ));
        }
        "scrollto" => {
            // `gg`/`G`, or `50 scrollto` for halfway down.
            let fraction = count.map(f64::from).unwrap_or(number(args, 0.0)?) / 100.0;
            browser.eval_js(&scroll_js(
                &format!("to({fraction})"),
                &format!("scrollTo(0, (document.documentElement.scrollHeight - innerHeight) * {fraction})"),
            ));
        }

        // ---- history and reload ----------------------------------------
        "back" => repeat(count, || {
            if let Some(v) = browser.active_view() {
                v.go_back()
            }
        }),
        "forward" => repeat(count, || {
            if let Some(v) = browser.active_view() {
                v.go_forward()
            }
        }),
        "reload" => {
            if let Some(v) = browser.active_view() {
                v.reload()
            }
        }
        "reloadhard" => {
            if let Some(v) = browser.active_view() {
                v.reload_bypass_cache()
            }
        }
        "stop" => {
            if let Some(v) = browser.active_view() {
                v.stop_loading()
            }
        }

        // ---- opening -----------------------------------------------------
        "open" | "o" => browser.open(&or_home(browser, args), OpenIn::Current),
        "tabopen" | "t" => browser.open(&or_home(browser, args), OpenIn::Tab),
        "bgopen" => browser.open(&or_home(browser, args), OpenIn::Background),
        // No separate windows yet: a new tab is the honest fallback.
        "winopen" | "w" => browser.open(&or_home(browser, args), OpenIn::Tab),
        "home" => {
            let home = browser.config.borrow().home.clone();
            browser.open(&home, OpenIn::Current);
        }

        // ---- tabs ----------------------------------------------------------
        "tabclose" | "tabc" => {
            if let Some(i) = browser.tabs.active_index() {
                browser.close_tab(i)
            }
        }
        "undo" | "tabundo" => browser.reopen_closed(),
        "tabnext" | "tabn" => browser.tabs.select_relative(count.unwrap_or(1) as i32),
        "tabprev" | "tabp" => browser.tabs.select_relative(-(count.unwrap_or(1) as i32)),
        // `gt`: bare it steps forward, with a count it jumps to that tab.
        "tabnext_gt" => match count {
            Some(n) => browser.goto_tab_absolute(n as i32),
            None => browser.tabs.select_relative(1),
        },
        "tabgoto" => {
            let n: i32 = match count {
                Some(count) => count as i32,
                None => args.trim().parse().map_err(|_| "tabgoto: need a number")?,
            };
            browser.goto_tab_absolute(n);
        }
        "tabmove" => {
            let arg = args.trim();
            let Some(from) = browser.tabs.active_index() else {
                return Ok(());
            };
            let to = if let Some(stripped) = arg.strip_prefix('+') {
                from as i32 + stripped.parse::<i32>().map_err(|_| "tabmove: need a number")?
            } else if arg.starts_with('-') {
                from as i32 + arg.parse::<i32>().map_err(|_| "tabmove: need a number")?
            } else if arg.is_empty() {
                from as i32
            } else {
                arg.parse::<i32>().map_err(|_| "tabmove: need a number")? - 1
            };
            browser
                .tabs
                .reorder(from, to.max(0).min(browser.tabs.len() as i32 - 1) as u32);
        }
        "bookmark" => browser.toggle_bookmark()?,
        "buffer" | "b" => browser.goto_buffer(args.trim())?,

        // ---- clipboard -------------------------------------------------------
        "clipboard" => match args.trim() {
            "yank" | "" => browser.yank_url(),
            "open" => browser.open_from_clipboard(OpenIn::Current),
            "tabopen" => browser.open_from_clipboard(OpenIn::Tab),
            other => return Err(format!("clipboard: unknown action {other}")),
        },

        // ---- find -------------------------------------------------------------
        "find" => browser.find(args.trim()),
        "findnext" => browser.find_step(true),
        "findprev" => browser.find_step(false),
        "nohlsearch" | "noh" => browser.find_finish(),

        // ---- zoom --------------------------------------------------------------
        "zoom" => {
            let mut parts = args.split_whitespace();
            let value: f64 = parts.next().unwrap_or("1").parse().map_err(|_| "zoom: need a number")?;
            let relative = parts.next() == Some("true");
            if let Some(v) = browser.active_view() {
                let level = if relative { v.zoom_level() + value } else { value };
                v.set_zoom_level(level.clamp(0.25, 5.0));
            }
        }

        // ---- modes and the sidebar ----------------------------------------------
        "mode" => match args.trim() {
            "normal" => browser.set_mode(Mode::Normal),
            "insert" => browser.set_mode(Mode::Insert),
            "ignore" => browser.set_mode(Mode::Ignore),
            "sidebar" => browser.set_mode(Mode::Sidebar),
            other => return Err(format!("mode: unknown mode {other}")),
        },
        "togglesidebar" => browser.toggle_sidebar(),
        "sidebarfocus" => browser.set_mode(Mode::Sidebar),
        "focusinput" => browser.focus_input(),

        // ---- hints ------------------------------------------------------------
        "hint" => crate::hints::start(browser, args.trim()),

        // ---- command line --------------------------------------------------------
        "fillcmdline" => browser.show_cmdline(&with_space(args), true),
        "fillcmdline_nohistory" => browser.show_cmdline(&with_space(args), false),
        "fillcmdline_withurl" => {
            let url = browser.tabs.active().map(|t| t.uri()).unwrap_or_default();
            browser.show_cmdline(&format!("{}{url}", with_space(args)), true);
        }

        // ---- configuration ----------------------------------------------------------
        "set" => {
            let (key, value) = split(args);
            if value.is_empty() {
                let current = browser
                    .config
                    .borrow()
                    .get(key)
                    .ok_or_else(|| format!("unknown option: {key}"))?;
                browser.echo(&format!("{key} = {current}"));
            } else {
                browser.config.borrow_mut().set(key, value)?;
                browser.config_changed();
            }
        }
        "bind" => {
            let (keys, command) = split(args);
            if keys.is_empty() {
                return Err("bind: need keys".into());
            }
            browser.input.borrow_mut().bind(Mode::Normal, keys, command);
        }
        "unbind" => {
            let keys = args.trim();
            browser.input.borrow_mut().bind(Mode::Normal, keys, "");
        }
        "source" => browser.source_rc(),

        // ---- adblock and dark mode ------------------------------------------------------
        "adblock" => crate::adblock::command(browser, args.trim())?,
        "darkmode" => crate::dark::command(browser, args.trim())?,

        "clearcache" => crate::session::clear_cache(browser),

        // ---- lifecycle --------------------------------------------------------------------
        "quit" | "q" => {
            if let Some(i) = browser.tabs.active_index() {
                browser.close_tab(i)
            }
        }
        "qall" | "quitall" => browser.window.close(),

        other => return Err(format!("unknown command: {other}")),
    }
    Ok(())
}

/// Call the page's scroll helper, or plain `window` scrolling on pages that
/// have no user scripts (about:blank, error pages).
fn scroll_js(helper: &str, fallback: &str) -> String {
    format!("window.__browserScroll ? window.__browserScroll.{helper} : window.{fallback}")
}

fn smooth(browser: &Rc<Browser>) -> bool {
    browser.config.borrow().smoothscroll
}

fn repeat(count: Option<u32>, mut action: impl FnMut()) {
    for _ in 0..count.unwrap_or(1).max(1) {
        action();
    }
}

fn number(args: &str, default: f64) -> Result<f64, String> {
    let a = args.trim();
    if a.is_empty() {
        return Ok(default);
    }
    a.parse().map_err(|_| format!("expected a number, got {a}"))
}

fn or_home(browser: &Rc<Browser>, args: &str) -> String {
    if args.trim().is_empty() {
        browser.config.borrow().home.clone()
    } else {
        args.trim().to_string()
    }
}

fn with_space(args: &str) -> String {
    let a = args.trim();
    if a.is_empty() {
        String::new()
    } else {
        format!("{a} ")
    }
}

/// Read `~/.config/browser/rc`, which is just a list of commands. A bad line
/// does not stop the rest; the first one is reported, with its number.
pub fn source(browser: &Rc<Browser>, path: &std::path::Path) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let mut errors = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = strip_comment(line);
        if line.is_empty() {
            continue;
        }
        let (name, rest) = split(line);
        if let Err(message) = dispatch(browser, name, rest, None) {
            errors.push(format!("rc line {}: {message}", i + 1));
        }
    }
    for error in &errors {
        eprintln!("browser: {error}");
    }
    match errors.len() {
        0 => Ok(()),
        1 => Err(errors.remove(0)),
        n => Err(format!("{} (and {} more)", errors[0], n - 1)),
    }
}

#[cfg(test)]
mod tests {
    use super::strip_comment;

    #[test]
    fn rc_comments_are_cut() {
        for (line, kept) in [
            ("set tabs.labels false         \" false = favicons only", "set tabs.labels false"),
            ("set dark off \"", "set dark off"),
            ("  \" a whole line", ""),
            ("# another", ""),
            ("set home https://a/#b", "set home https://a/#b"),
            ("bind x tabclose \" close", "bind x tabclose"),
            ("bind \" hint -t", "bind \" hint -t"),
            ("bind \" hint -t \" why", "bind \" hint -t"),
            ("unbind \"", "unbind \""),
            ("bind gx open say \"hi there\"", "bind gx open say \"hi there\""),
        ] {
            assert_eq!(strip_comment(line), kept, "{line}");
        }
    }
}
