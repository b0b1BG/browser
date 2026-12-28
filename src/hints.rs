//! Hint mode. An injected script labels every visible clickable element with
//! a home-row tag; the keys you type are forwarded to it and it reports back
//! what to do.

use std::cell::Cell;
use std::rc::Rc;

use webkit::prelude::*;

use crate::browser::{Browser, OpenIn};
use crate::input::Mode;

/// What a successful hint should do once the script has found its element.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// `f` — click it in this tab.
    Click,
    /// `F` — open its link in a new tab, switching to it.
    NewTab,
    /// `;t` — open its link in a background tab.
    Background,
    /// `;y` — copy its link.
    Yank,
    /// `;i` — focus it.
    Input,
}

impl Action {
    fn parse(flags: &str) -> Self {
        match flags.trim() {
            "-t" => Action::NewTab,
            "-b" => Action::Background,
            "-y" => Action::Yank,
            "-i" => Action::Input,
            _ => Action::Click,
        }
    }

    /// The selector family and activation the script should use.
    fn js_mode(self) -> &'static str {
        match self {
            // These three only need the link, not a click.
            Action::NewTab | Action::Background | Action::Yank => "url",
            Action::Input => "input",
            Action::Click => "click",
        }
    }
}

thread_local! {
    static ACTION: Cell<Action> = const { Cell::new(Action::Click) };
}

/// Separator between the script's status word and its payload.
const SEP: char = '\u{1f}';

const HINT_JS: &str = r#"
window.__hints = (() => {
  const CHARS = 'asdfghjkl;';
  const SEP = '\u001f';
  const CLICKABLE = 'a[href], button, input, select, textarea, summary, area[href], ' +
    '[onclick], [role=button], [role=link], [role=checkbox], [role=tab], [tabindex]:not([tabindex="-1"]), ' +
    '[contenteditable=true]';
  const EDITABLE = 'input:not([type=hidden]):not([type=button]):not([type=submit]):not([disabled]), ' +
    'textarea, select, [contenteditable=true]';

  let hints = [];
  let typed = '';
  let container = null;
  let mode = 'click';

  const onScreen = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return null;
    if (r.bottom < 0 || r.right < 0 || r.top > innerHeight || r.left > innerWidth) return null;
    const style = getComputedStyle(el);
    if (style.visibility === 'hidden' || style.display === 'none' || style.opacity === '0') return null;
    return r;
  };

  // Shortest fixed-length labels that cover the element count, so common
  // targets stay one keystroke.
  const labels = (count) => {
    let length = 1;
    while (Math.pow(CHARS.length, length) < count) length++;
    const out = [];
    for (let i = 0; i < count; i++) {
      let n = i, label = '';
      for (let k = 0; k < length; k++) {
        label = CHARS[n % CHARS.length] + label;
        n = Math.floor(n / CHARS.length);
      }
      out.push(label);
    }
    return out;
  };

  const clear = () => {
    if (container) container.remove();
    container = null;
    hints = [];
    typed = '';
  };

  const start = (requested) => {
    clear();
    mode = requested;
    const selector = mode === 'input' ? EDITABLE : CLICKABLE;
    const found = [];
    for (const el of document.querySelectorAll(selector)) {
      const rect = onScreen(el);
      if (!rect) continue;
      if (mode === 'url' && !el.href) continue;
      found.push({ el, rect });
    }
    if (!found.length) return 0;

    container = document.createElement('div');
    container.style.cssText = 'all:initial;position:fixed;top:0;left:0;width:0;height:0;z-index:2147483647';
    const tags = labels(found.length);
    found.forEach((item, i) => {
      const tag = document.createElement('span');
      tag.textContent = tags[i];
      tag.style.cssText = 'all:initial;position:fixed;font:bold 11px monospace;' +
        'background:#ffd76e;color:#1a1a1a;border:1px solid #a5790a;border-radius:3px;' +
        'padding:0 3px;line-height:14px;z-index:2147483647;' +
        'top:' + Math.max(0, item.rect.top - 2) + 'px;left:' + Math.max(0, item.rect.left - 2) + 'px';
      container.appendChild(tag);
      hints.push({ el: item.el, tag, label: tags[i] });
    });
    document.documentElement.appendChild(container);
    return hints.length;
  };

  const EDITABLE_TARGET = (el) => {
    if (!el) return false;
    if (el.isContentEditable) return true;
    const tag = el.tagName;
    if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
    if (tag !== 'INPUT') return false;
    const type = (el.type || 'text').toLowerCase();
    return !['button', 'checkbox', 'radio', 'submit', 'reset', 'file', 'image', 'hidden'].includes(type);
  };

  const activate = (hint) => {
    const el = hint.el;
    if (mode === 'url') {
      const url = el.href;
      clear();
      return 'url' + SEP + url;
    }
    // Focusing from a hint is a deliberate act, but the page never saw the
    // keystroke, so tell the focus tracker not to treat it as autofocus.
    if (window.__browserInteracted) window.__browserInteracted();
    const editable = EDITABLE_TARGET(el);
    if (mode === 'input' || editable) {
      clear();
      el.focus({ preventScroll: true });
      if (el.select) el.select();
      // Clicking a text box would only move the caret; focus is the point.
      if (!editable) el.click();
      return editable ? 'insert' : 'done';
    }
    clear();
    el.focus({ preventScroll: true });
    el.click();
    return 'done';
  };

  return {
    start,
    clear,
    press(key) {
      if (!hints.length) return 'none';
      if (key === 'BS') {
        typed = typed.slice(0, -1);
      } else if (key.length === 1) {
        typed += key;
      } else {
        return 'pending';
      }
      const matches = hints.filter((h) => h.label.startsWith(typed));
      if (!matches.length) { clear(); return 'none'; }
      if (matches.length === 1 && matches[0].label === typed) return activate(matches[0]);
      for (const hint of hints) {
        hint.tag.style.opacity = hint.label.startsWith(typed) ? '1' : '0.25';
      }
      return 'pending';
    },
  };
})();
"#;

/// `f`, `F`, `;y`, `;t`, `;i`.
pub fn start(browser: &Rc<Browser>, flags: &str) {
    let action = Action::parse(flags);
    ACTION.with(|a| a.set(action));

    let Some(view) = browser.active_view() else {
        return;
    };
    let script = format!("{HINT_JS}; window.__hints.start('{}')", action.js_mode());
    let b = browser.clone();
    view.evaluate_javascript(
        &script,
        None,
        None,
        gtk::gio::Cancellable::NONE,
        move |result| match result {
            Ok(value) if value.to_int32() > 0 => b.set_mode(Mode::Hint),
            Ok(_) => b.echo("no hints"),
            Err(error) => b.echo_error(&format!("hints: {error}")),
        },
    );
}

/// Keys typed while hints are showing.
pub fn key(browser: &Rc<Browser>, key: &str) {
    if key == "<Esc>" {
        cancel(browser);
        return;
    }
    // Only plain characters and backspace mean anything to the script.
    let js_key = match key {
        "<BS>" => "BS".to_string(),
        k if k.chars().count() == 1 => k.to_string(),
        _ => return,
    };

    let Some(view) = browser.active_view() else {
        return;
    };
    let script = format!(
        "window.__hints ? window.__hints.press('{}') : 'none'",
        escape(&js_key)
    );
    let b = browser.clone();
    view.evaluate_javascript(
        &script,
        None,
        None,
        gtk::gio::Cancellable::NONE,
        move |result| {
            let Ok(value) = result else {
                b.set_mode(Mode::Normal);
                return;
            };
            let reply = value.to_str().to_string();
            finish(&b, &reply);
        },
    );
}

fn finish(browser: &Rc<Browser>, reply: &str) {
    if reply == "pending" {
        return;
    }
    // The script focused a text box, so carry on typing into it.
    browser.set_mode(if reply == "insert" {
        Mode::Insert
    } else {
        Mode::Normal
    });

    let Some((kind, payload)) = reply.split_once(SEP) else {
        return; // "done" or "none": the script already did the work.
    };
    if kind != "url" || payload.is_empty() {
        return;
    }
    match ACTION.with(|a| a.get()) {
        Action::Yank => browser.yank(payload),
        Action::NewTab => browser.open(payload, OpenIn::Tab),
        Action::Background => browser.open(payload, OpenIn::Background),
        _ => browser.open(payload, OpenIn::Current),
    }
}

pub fn cancel(browser: &Rc<Browser>) {
    browser.eval_js("window.__hints && window.__hints.clear()");
    browser.set_mode(Mode::Normal);
}

fn escape(key: &str) -> String {
    key.replace('\\', "\\\\").replace('\'', "\\'")
}
