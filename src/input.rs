use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::browser::Browser;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Mode {
    #[default]
    Normal,
    Insert,
    Hint,
    Command,
    Ignore,
    Sidebar,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Normal => "",
            Mode::Insert => "-- INSERT --",
            Mode::Hint => "-- HINT --",
            Mode::Command => "",
            Mode::Ignore => "-- IGNORE --",
            Mode::Sidebar => "-- TABS --",
        }
    }
}

const MAX_COUNT: u32 = 10_000;

const PENDING_TIMEOUT_MS: u32 = 1000;

pub struct Input {
    pub mode: Mode,
    pending: String,
    count: Option<u32>,
    timeout: Option<glib::SourceId>,
    normal: BTreeMap<String, String>,
    sidebar: BTreeMap<String, String>,
}

impl Input {
    pub fn new() -> Self {
        Self {
            mode: Mode::Normal,
            pending: String::new(),
            count: None,
            timeout: None,
            normal: default_normal_bindings(),
            sidebar: default_sidebar_bindings(),
        }
    }

    pub fn bind(&mut self, mode: Mode, keys: &str, command: &str) {
        let map = self.map_mut(mode);
        if command.is_empty() {
            map.remove(keys);
        } else {
            map.insert(keys.to_string(), command.to_string());
        }
    }

    pub fn bindings(&self, mode: Mode) -> &BTreeMap<String, String> {
        match mode {
            Mode::Sidebar => &self.sidebar,
            _ => &self.normal,
        }
    }

    fn map_mut(&mut self, mode: Mode) -> &mut BTreeMap<String, String> {
        match mode {
            Mode::Sidebar => &mut self.sidebar,
            _ => &mut self.normal,
        }
    }

    fn clear_pending(&mut self) {
        self.pending.clear();
        self.count = None;
        if let Some(id) = self.timeout.take() {
            id.remove();
        }
    }
}

impl Default for Input {
    fn default() -> Self {
        Self::new()
    }
}

enum Step {
    Run(String, Option<u32>),
    Pending,
    Reset,
    Pass,
}

pub fn attach(browser: &Rc<Browser>) {
    let controller = gtk::EventControllerKey::new();
    controller.set_propagation_phase(gtk::PropagationPhase::Capture);

    let b = browser.clone();
    controller.connect_key_pressed(move |_, keyval, _, state| {
        let Some(key) = notation(keyval, state) else {
            return glib::Propagation::Proceed;
        };
        handle(&b, &key)
    });
    browser.window.add_controller(controller);
}

fn handle(browser: &Rc<Browser>, key: &str) -> glib::Propagation {
    let mode = browser.input.borrow().mode;

    match mode {
        Mode::Command => return glib::Propagation::Proceed,
        Mode::Insert => {
            if key == "<Esc>" {
                browser.blur_and_normalize();
                return glib::Propagation::Stop;
            }
            if key == "<S-Insert>" {
                browser.set_mode(Mode::Ignore);
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        Mode::Ignore => {
            if key == "<S-Insert>" {
                browser.set_mode(Mode::Normal);
                return glib::Propagation::Stop;
            }
            return glib::Propagation::Proceed;
        }
        Mode::Hint => {
            crate::hints::key(browser, key);
            return glib::Propagation::Stop;
        }
        Mode::Normal | Mode::Sidebar => {}
    }

    if key == "<Esc>" {
        browser.input.borrow_mut().clear_pending();
        if mode == Mode::Sidebar {
            browser.set_mode(Mode::Normal);
        } else {
            browser.exit_fullscreen();
        }
        browser.show_pending("");
        return glib::Propagation::Stop;
    }

    let step = step(browser, mode, key);
    match step {
        Step::Run(command, count) => {
            browser.show_pending("");
            crate::commands::execute(browser, &command, count);
            glib::Propagation::Stop
        }
        Step::Pending => {
            arm_timeout(browser);
            let pending = browser.input.borrow().pending.clone();
            browser.show_pending(&pending);
            glib::Propagation::Stop
        }
        Step::Reset => {
            browser.show_pending("");
            glib::Propagation::Stop
        }
        Step::Pass => glib::Propagation::Proceed,
    }
}

fn step(browser: &Rc<Browser>, mode: Mode, key: &str) -> Step {
    let mut input = browser.input.borrow_mut();

    if input.pending.is_empty() && key.len() == 1 {
        let c = key.chars().next().expect("len 1");
        if c.is_ascii_digit() && !(c == '0' && input.count.is_none()) {
            let digit = c.to_digit(10).expect("ascii digit");
            let count = (input.count.unwrap_or(0).saturating_mul(10) + digit).min(MAX_COUNT);
            input.count = Some(count);
            return Step::Pending;
        }
    }

    if let Some(id) = input.timeout.take() {
        id.remove();
    }
    input.pending.push_str(key);
    let pending = input.pending.clone();

    if let Some(command) = input.bindings(mode).get(&pending).cloned() {
        let count = input.count;
        input.clear_pending();
        return Step::Run(command, count);
    }
    if input
        .bindings(mode)
        .keys()
        .any(|k| k.starts_with(&pending) && k.as_str() != pending)
    {
        return Step::Pending;
    }

    input.clear_pending();
    if mode == Mode::Sidebar {
        Step::Reset
    } else {
        Step::Pass
    }
}

fn arm_timeout(browser: &Rc<Browser>) {
    let b = browser.clone();
    let id = glib::timeout_add_local_once(
        std::time::Duration::from_millis(PENDING_TIMEOUT_MS as u64),
        move || {
            let mut input = b.input.borrow_mut();
            input.timeout = None;
            input.clear_pending();
            drop(input);
            b.show_pending("");
        },
    );
    if let Some(previous) = browser.input.borrow_mut().timeout.replace(id) {
        previous.remove();
    }
}

pub fn notation(keyval: gdk::Key, state: gdk::ModifierType) -> Option<String> {
    use gdk::Key;

    let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
    let alt = state.contains(gdk::ModifierType::ALT_MASK);
    let shift = state.contains(gdk::ModifierType::SHIFT_MASK);

    let named = match keyval {
        Key::Escape => Some("Esc"),
        Key::Return | Key::KP_Enter => Some("CR"),
        Key::Tab | Key::ISO_Left_Tab => Some("Tab"),
        Key::BackSpace => Some("BS"),
        Key::space => Some("Space"),
        Key::Insert => Some("Insert"),
        Key::Delete => Some("Del"),
        Key::Up => Some("Up"),
        Key::Down => Some("Down"),
        Key::Left => Some("Left"),
        Key::Right => Some("Right"),
        Key::Home => Some("Home"),
        Key::End => Some("End"),
        Key::Page_Up => Some("PageUp"),
        Key::Page_Down => Some("PageDown"),
        _ => None,
    };

    if let Some(name) = named {
        let mut prefix = String::new();
        if ctrl {
            prefix.push_str("C-");
        }
        if alt {
            prefix.push_str("A-");
        }
        if shift {
            prefix.push_str("S-");
        }
        return Some(format!("<{prefix}{name}>"));
    }

    if matches!(
        keyval,
        Key::Shift_L
            | Key::Shift_R
            | Key::Control_L
            | Key::Control_R
            | Key::Alt_L
            | Key::Alt_R
            | Key::Super_L
            | Key::Super_R
            | Key::Meta_L
            | Key::Meta_R
            | Key::Hyper_L
            | Key::Hyper_R
            | Key::Caps_Lock
            | Key::Num_Lock
            | Key::ISO_Level3_Shift
    ) {
        return None;
    }

    let ch = keyval.to_unicode()?;
    if ctrl || alt {
        let mut prefix = String::new();
        if ctrl {
            prefix.push_str("C-");
        }
        if alt {
            prefix.push_str("A-");
        }
        let base = keyval.to_lower().to_unicode().unwrap_or(ch);
        if shift {
            prefix.push_str("S-");
        }
        return Some(format!("<{prefix}{base}>"));
    }
    if ch.is_control() {
        return None;
    }
    Some(ch.to_string())
}

fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn default_normal_bindings() -> BTreeMap<String, String> {
    map(&[
        ("j", "scrollline 3"),
        ("k", "scrollline -3"),
        ("h", "scrollpx -40"),
        ("l", "scrollpx 40"),
        ("<Down>", "scrollline 3"),
        ("<Up>", "scrollline -3"),
        ("gg", "scrollto 0"),
        ("G", "scrollto 100"),
        ("<C-d>", "scrollpage 0.5"),
        ("<C-u>", "scrollpage -0.5"),
        ("<C-f>", "scrollpage 1"),
        ("<C-b>", "scrollpage -1"),
        ("<Space>", "scrollpage 0.5"),
        ("H", "back"),
        ("L", "forward"),
        ("r", "reload"),
        ("R", "reloadhard"),
        ("o", "fillcmdline open"),
        ("O", "fillcmdline_withurl open"),
        ("t", "fillcmdline tabopen"),
        ("T", "fillcmdline_withurl tabopen"),
        ("w", "fillcmdline winopen"),
        ("p", "clipboard open"),
        ("P", "clipboard tabopen"),
        ("d", "tabclose"),
        ("u", "undo"),
        ("J", "tabprev"),
        ("K", "tabnext"),
        ("gt", "tabnext_gt"),
        ("gT", "tabprev"),
        ("b", "fillcmdline buffer"),
        ("A", "bookmark"),
        ("gv", "togglesidebar"),
        ("gs", "sidebarfocus"),
        ("yy", "clipboard yank"),
        ("/", "fillcmdline_nohistory find"),
        ("n", "findnext"),
        ("N", "findprev"),
        ("zi", "zoom 0.1 true"),
        ("zo", "zoom -0.1 true"),
        ("zz", "zoom 1"),
        ("gi", "focusinput"),
        ("f", "hint"),
        ("F", "hint -t"),
        (";y", "hint -y"),
        (";t", "hint -b"),
        (";i", "hint -i"),
        (":", "fillcmdline_nohistory"),
        ("<S-Insert>", "mode ignore"),
    ])
}

fn default_sidebar_bindings() -> BTreeMap<String, String> {
    map(&[
        ("j", "tabnext"),
        ("k", "tabprev"),
        ("<Down>", "tabnext"),
        ("<Up>", "tabprev"),
        ("gg", "tabgoto 1"),
        ("G", "tabgoto -1"),
        ("d", "tabclose"),
        ("u", "undo"),
        ("<CR>", "mode normal"),
        ("gv", "togglesidebar"),
    ])
}

pub type Shared = RefCell<Input>;
