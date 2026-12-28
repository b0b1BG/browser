//! The window: a horizontal `Paned` with the tab sidebar on one side and the
//! content `Stack`, status line and command line on the other.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use webkit::prelude::*;

use crate::config::{self, Config, TabsPosition, TabsShow};
use crate::input::{Input, Mode};
use crate::tabs::{Tab, Tabs};

/// How many completion rows to show at once.
const MAX_COMPLETIONS: usize = 12;

/// Reports editable-element focus so insert mode switches itself on.
const FOCUS_SCRIPT: &str = r#"
(() => {
  let interacted = false;
  for (const type of ['keydown', 'mousedown', 'touchstart', 'wheel']) {
    window.addEventListener(type, () => { interacted = true; }, { capture: true, once: true });
  }
  // Hint mode focuses elements without the page ever seeing a key or click,
  // so it marks the interaction itself.
  window.__browserInteracted = () => { interacted = true; };
  const post = (v) => { try { window.webkit.messageHandlers.focuschange.postMessage(!!v); } catch (e) {} };
  const editable = (el) => {
    if (!el) return false;
    if (el.isContentEditable) return true;
    const tag = el.tagName;
    if (tag === 'TEXTAREA' || tag === 'SELECT') return true;
    if (tag !== 'INPUT') return false;
    const type = (el.type || 'text').toLowerCase();
    return !['button', 'checkbox', 'radio', 'submit', 'reset', 'file', 'image', 'hidden'].includes(type);
  };
  document.addEventListener('focusin', (e) => {
    // A page that grabs focus before the user has touched it would otherwise
    // drop us into insert mode on load.
    if (!interacted && !window.__browserAllowAutofocus && editable(e.target)) {
      e.target.blur();
      post(false);
      return;
    }
    post(editable(e.target));
  }, true);
  document.addEventListener('focusout', () => post(false), true);
  window.addEventListener('pageshow', () => post(interacted && editable(document.activeElement)));
})();
"#;

/// Keyboard scrolling. Picks the element that should scroll — the one last
/// clicked or wheeled in, else the page, else the biggest scrollable box on
/// screen (web apps that scroll an inner pane) — and eases toward a target
/// that each key press moves, so a held `j` glides instead of stepping.
const SCROLL_SCRIPT: &str = r#"
(() => {
  if (window.__browserScroll) return;
  const anims = new Map();
  let raf = 0, last = 0, stepped = 0, lastTarget = null;
  const forget = (e) => {
    lastTarget = (e.composedPath && e.composedPath()[0]) || e.target;
    anims.clear();
  };
  window.addEventListener('mousedown', forget, { capture: true, passive: true });
  window.addEventListener('wheel', forget, { capture: true, passive: true });

  const root = () => document.scrollingElement || document.documentElement;
  const room = (el, y) => y ? el.scrollHeight - el.clientHeight : el.scrollWidth - el.clientWidth;
  const overflows = (el, y) => {
    const o = getComputedStyle(el)[y ? 'overflowY' : 'overflowX'];
    return o === 'auto' || o === 'scroll' || o === 'overlay';
  };
  const rootScrolls = (y) => {
    if (room(root(), y) < 2) return false;
    const prop = y ? 'overflowY' : 'overflowX';
    const html = getComputedStyle(document.documentElement)[prop];
    const body = document.body ? getComputedStyle(document.body)[prop] : 'visible';
    const v = html !== 'visible' ? html : body;
    return v !== 'hidden' && v !== 'clip';
  };
  const scrollable = (el, y) => {
    if (!el || el.nodeType !== 1) return false;
    if (el === root()) return rootScrolls(y);
    if (el === document.body || el === document.documentElement) return false;
    return room(el, y) >= 2 && overflows(el, y);
  };
  const parent = (el) => el.parentElement || (el.getRootNode && el.getRootNode().host) || null;
  const climb = (el, y) => {
    for (; el; el = parent(el)) if (scrollable(el, y)) return el;
    return null;
  };
  let biggest = null;
  const largest = (y) => {
    if (biggest && biggest.isConnected && scrollable(biggest, y)) return biggest;
    biggest = null;
    let area = 0;
    const all = document.body ? document.body.getElementsByTagName('*') : [];
    for (let i = 0; i < all.length; i++) {
      const el = all[i];
      if (room(el, y) < 2 || !overflows(el, y)) continue;
      const r = el.getBoundingClientRect();
      const w = Math.min(r.right, innerWidth) - Math.max(r.left, 0);
      const h = Math.min(r.bottom, innerHeight) - Math.max(r.top, 0);
      if (w > 0 && h > 0 && w * h > area) { area = w * h; biggest = el; }
    }
    return biggest;
  };
  const target = (y) => {
    const active = document.activeElement;
    return climb(lastTarget, y)
      || (active && active !== document.body ? climb(active, y) : null)
      || (rootScrolls(y) ? root() : null)
      || largest(y)
      || root();
  };

  const pos = (el) => el === root() ? { x: scrollX, y: scrollY } : { x: el.scrollLeft, y: el.scrollTop };
  // `instant` overrides a page's CSS `scroll-behavior: smooth`, which would
  // otherwise start a native animation on every frame of ours.
  const set = (el, x, y) => (el === root() ? window : el).scrollTo({ left: x, top: y, behavior: 'instant' });
  const clamp = (v, max) => Math.max(0, Math.min(max, v));
  const step = (now) => {
    raf = 0;
    stepped = performance.now();
    // About 30% of the remaining distance per 60 Hz frame, whatever the rate.
    const k = 1 - Math.pow(0.7, Math.max(1, now - last) / 16.7);
    last = now;
    for (const [el, t] of anims) {
      const c = pos(el);
      const dx = t.x - c.x, dy = t.y - c.y;
      if (Math.abs(dx) < 1 && Math.abs(dy) < 1) { anims.delete(el); continue; }
      const move = (d) => Math.abs(d) < 1 ? d : Math.sign(d) * Math.max(1, Math.abs(d) * k);
      set(el, c.x + move(dx), c.y + move(dy));
      const a = pos(el);
      // Blocked: a scroll-snap or the page itself is holding position.
      if (Math.abs(a.x - c.x) < 0.5 && Math.abs(a.y - c.y) < 0.5) anims.delete(el);
    }
    if (anims.size) raf = requestAnimationFrame(step);
  };
  // No frame for a while (a throttled or unpainted page): land on the target
  // instead of not moving at all.
  const watchdog = () => {
    if (!raf || performance.now() - stepped < 100) return;
    cancelAnimationFrame(raf);
    raf = 0;
    for (const [el, t] of anims) set(el, t.x, t.y);
    anims.clear();
  };
  const go = (el, dx, dy, smooth) => {
    const from = anims.get(el) || pos(el);
    const t = { x: clamp(from.x + dx, room(el, false)), y: clamp(from.y + dy, room(el, true)) };
    if (!smooth) { anims.delete(el); set(el, t.x, t.y); return; }
    anims.set(el, t);
    if (!raf) {
      last = stepped = performance.now();
      raf = requestAnimationFrame(step);
    }
    setTimeout(watchdog, 150);
  };
  window.__browserScroll = {
    by(dx, dy, smooth) { go(target(dy !== 0), dx, dy, smooth); },
    page(f, smooth) {
      const el = target(true);
      go(el, 0, f * (el === root() ? innerHeight : el.clientHeight), smooth);
    },
    to(f) {
      const el = target(true);
      anims.delete(el);
      set(el, pos(el).x, room(el, true) * f);
    },
  };
})();
"#;

/// Hide VP9 and AV1 from sites (`media.h264only`), so they pick H.264.
const H264_SCRIPT: &str = r#"
(() => {
  const avoid = /\b(vp0?9|vp0?8|av01)\b/i;
  const wrap = (cls) => {
    if (!cls || !cls.isTypeSupported) return;
    const original = cls.isTypeSupported.bind(cls);
    cls.isTypeSupported = (type) => !avoid.test(String(type)) && original(type);
  };
  wrap(window.MediaSource);
  wrap(window.ManagedMediaSource);
  const canPlay = HTMLMediaElement.prototype.canPlayType;
  HTMLMediaElement.prototype.canPlayType = function (type) {
    return avoid.test(String(type)) ? '' : canPlay.call(this, type);
  };
  const caps = navigator.mediaCapabilities;
  if (caps && caps.decodingInfo) {
    const decodingInfo = caps.decodingInfo.bind(caps);
    caps.decodingInfo = (config) => {
      const type = config && config.video && config.video.contentType;
      return avoid.test(String(type))
        ? Promise.resolve({ supported: false, smooth: false, powerEfficient: false })
        : decodingInfo(config);
    };
  }
})();
"#;

/// A tab we closed, kept so `u` can bring it back.
struct ClosedTab {
    uri: String,
    index: u32,
    /// Its back/forward list and scroll position.
    state: Option<webkit::WebViewSessionState>,
}

/// What the status line says instead of the address.
struct Message {
    text: String,
    error: bool,
    /// Page activity clears a message, but not before this.
    keep_until: Option<Instant>,
}

/// One row of the completion list.
struct Candidate {
    /// What Tab writes after the command name.
    value: String,
    description: String,
}

impl From<&&str> for Candidate {
    fn from(name: &&str) -> Self {
        Self {
            value: name.to_string(),
            description: String::new(),
        }
    }
}

pub struct Browser {
    pub window: gtk::ApplicationWindow,
    pub paned: gtk::Paned,
    pub stack: gtk::Stack,
    pub status: gtk::Label,
    pub indicator: gtk::Label,
    status_bar: gtk::Box,
    pub cmdline: gtk::Entry,
    /// Completion list shown above the command line.
    completions: gtk::ListBox,
    completion_box: gtk::ScrolledWindow,
    candidates: RefCell<Vec<String>>,
    candidate: Cell<Option<usize>>,
    /// Set while Tab writes a candidate into the entry, so that the list being
    /// walked is not recomputed from the text it just produced.
    cycling: Cell<bool>,
    pub sidebar: gtk::Widget,
    pub tabs: Rc<Tabs>,
    /// Mirrors `tabs.labels` for the sidebar factory, which needs it when a
    /// row is built rather than when the config is read.
    tab_labels: Rc<Cell<bool>>,
    pub config: RefCell<Config>,
    pub input: RefCell<Input>,
    pub adblock: crate::adblock::Adblock,
    pub dark: crate::dark::Dark,

    /// One session, one context and one content manager for every tab — the
    /// single biggest RAM win, and it keeps our injected scripts in one place.
    session: webkit::NetworkSession,
    context: webkit::WebContext,
    pub content: webkit::UserContentManager,

    closed: RefCell<Vec<ClosedTab>>,
    /// Pending debounced session write, see `save_session_soon`.
    save_pending: RefCell<Option<glib::SourceId>>,
    /// Pending hide for `tabs.show auto`.
    autohide: RefCell<Option<glib::SourceId>>,
    history: RefCell<Vec<String>>,
    history_pos: Cell<usize>,
    find_text: RefCell<String>,
    message: RefCell<Option<Message>>,
    /// The link under the mouse pointer.
    hover: RefCell<Option<String>>,
    /// The view showing an element (usually a video) fullscreen.
    fullscreen: RefCell<Option<webkit::WebView>>,
    /// Set while the rc file runs, see `config_changed`.
    sourcing: Cell<bool>,
}

pub fn build(app: &gtk::Application, urls: Vec<String>) -> Rc<Browser> {
    let browser = Browser::new(app);
    browser.source_rc();
    if urls.is_empty() {
        if !crate::session::restore(&browser) {
            let home = browser.config.borrow().home.clone();
            browser.open(&home, OpenIn::Current);
        }
    } else {
        for url in urls {
            browser.open(&url, OpenIn::Tab);
        }
    }
    browser.window.present();
    browser
}

/// Where a URL should land, mirroring Tridactyl's `o`/`t`/`T`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenIn {
    /// Reuse the active tab, creating one if there is none.
    Current,
    /// New tab, switch to it.
    Tab,
    /// New tab after the active one, stay where we are.
    Background,
}

impl Browser {
    fn new(app: &gtk::Application) -> Rc<Self> {
        let config = Config::default();

        let session = webkit::NetworkSession::new(
            Some(&config::data_dir().display().to_string()),
            Some(&config::cache_dir().display().to_string()),
        );
        session.set_itp_enabled(true);
        if let Some(manager) = session.website_data_manager() {
            manager.set_favicons_enabled(true);
        }
        let context = webkit::WebContext::builder().build();
        // The back/forward page cache is only honoured under this cache model.
        context.set_cache_model(webkit::CacheModel::WebBrowser);
        let content = webkit::UserContentManager::new();

        let stack = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::None)
            .build();

        let status = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .hexpand(true)
            .single_line_mode(true)
            .build();
        status.add_css_class("statusline");
        let indicator = gtk::Label::builder().xalign(1.0).build();
        indicator.add_css_class("statusline");

        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        status_bar.append(&status);
        status_bar.append(&indicator);
        status_bar.add_css_class("statusbar");

        let cmdline = gtk::Entry::builder().visible(false).build();
        cmdline.add_css_class("cmdline");

        let completions = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::Single)
            .build();
        completions.add_css_class("completions");
        let completion_box = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .max_content_height(220)
            .propagate_natural_height(true)
            .visible(false)
            .child(&completions)
            .build();

        let content_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        content_box.append(&stack);
        content_box.append(&completion_box);
        content_box.append(&cmdline);
        content_box.append(&status_bar);

        let tabs = Rc::new(Tabs::new());
        let tab_labels = Rc::new(Cell::new(config.tabs.labels));
        let sidebar = crate::sidebar::build(&tabs, &tab_labels);

        let paned = gtk::Paned::builder()
            .orientation(gtk::Orientation::Horizontal)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .resize_start_child(false)
            .build();

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title(crate::APP_NAME)
            .default_width(1280)
            .default_height(800)
            .child(&paned)
            .build();

        let this = Rc::new(Self {
            window,
            paned,
            stack,
            status,
            indicator,
            status_bar,
            cmdline,
            completions,
            completion_box,
            candidates: RefCell::new(Vec::new()),
            candidate: Cell::new(None),
            cycling: Cell::new(false),
            sidebar,
            tabs,
            tab_labels,
            config: RefCell::new(config),
            input: RefCell::new(Input::new()),
            adblock: crate::adblock::Adblock::new(),
            dark: crate::dark::Dark::new(),
            session,
            context,
            content,
            closed: RefCell::new(Vec::new()),
            save_pending: RefCell::new(None),
            autohide: RefCell::new(None),
            history: RefCell::new(Vec::new()),
            history_pos: Cell::new(0),
            find_text: RefCell::new(String::new()),
            message: RefCell::new(None),
            hover: RefCell::new(None),
            fullscreen: RefCell::new(None),
            sourcing: Cell::new(false),
        });

        // Cookies outlive the process.
        if let Some(cookies) = this.session.cookie_manager() {
            let path = config::data_dir().join("cookies.sqlite");
            let _ = std::fs::create_dir_all(config::data_dir());
            cookies.set_persistent_storage(
                &path.display().to_string(),
                webkit::CookiePersistentStorage::Sqlite,
            );
            cookies.set_accept_policy(webkit::CookieAcceptPolicy::NoThirdParty);
        }

        // Last chance to write the session out.
        let b = this.clone();
        this.window.connect_close_request(move |_| {
            crate::session::save(&b);
            crate::session::compact();
            glib::Propagation::Proceed
        });

        this.apply_layout();
        crate::dark::apply_gtk_theme();
        this.install_focus_tracking();
        this.wire_cmdline();
        crate::input::attach(&this);
        crate::adblock::init(&this);
        crate::downloads::init(&this);
        crate::sidebar::wire(&this);

        // The selection is the source of truth for "active tab": the stack and
        // the status line just follow it.
        let b = this.clone();
        this.tabs
            .selection()
            .connect_selected_item_notify(move |_| b.sync_active());

        this
    }

    // ---- layout ---------------------------------------------------------

    /// Lay the sidebar out per `tabs.position` / `tabs.show` / `tabs.width` /
    /// `tabs.labels`.
    pub fn apply_layout(self: &Rc<Self>) {
        let cfg = self.config.borrow();
        let content = self
            .stack
            .parent()
            .expect("stack is wrapped in the content box");

        self.paned.set_start_child(None::<&gtk::Widget>);
        self.paned.set_end_child(None::<&gtk::Widget>);

        if self.tab_labels.get() != cfg.tabs.labels {
            self.tab_labels.set(cfg.tabs.labels);
            crate::sidebar::refresh(self, &self.tabs, &self.tab_labels);
        }
        let width = if cfg.tabs.labels {
            cfg.tabs.width
        } else {
            crate::sidebar::ICON_WIDTH
        };

        self.sidebar
            .set_visible(cfg.tabs.show == TabsShow::Always && self.fullscreen.borrow().is_none());
        self.sidebar.set_size_request(width, -1);

        match cfg.tabs.position {
            TabsPosition::Left => {
                self.paned.set_start_child(Some(&self.sidebar));
                self.paned.set_end_child(Some(&content));
                self.paned.set_position(width);
            }
            TabsPosition::Right => {
                self.paned.set_start_child(Some(&content));
                self.paned.set_end_child(Some(&self.sidebar));
                self.paned
                    .set_position((self.paned.width() - width).max(0));
            }
        }
    }

    pub fn toggle_sidebar(&self) {
        let visible = !self.sidebar.is_visible();
        self.sidebar.set_visible(visible);
        self.config.borrow_mut().tabs.show = if visible {
            TabsShow::Always
        } else {
            TabsShow::Never
        };
    }

    /// Options changed: lay out again and rebuild what pages get. The rc file
    /// sets a dozen of them, and rebuilding means copying every cosmetic
    /// filter, so while it runs this waits for the last line.
    pub fn config_changed(self: &Rc<Self>) {
        if self.sourcing.get() {
            return;
        }
        self.apply_layout();
        self.refresh_user_scripts();
    }

    // ---- fullscreen -------------------------------------------------------

    /// WebKit makes the window fullscreen for a video, but the page is only
    /// one widget in it: our own chrome has to step aside as well.
    fn enter_fullscreen(&self, view: &webkit::WebView) {
        *self.fullscreen.borrow_mut() = Some(view.clone());
        self.sidebar.set_visible(false);
        self.status_bar.set_visible(false);
    }

    fn leave_fullscreen(&self) {
        if self.fullscreen.borrow_mut().take().is_none() {
            return;
        }
        self.status_bar.set_visible(true);
        self.sidebar
            .set_visible(self.config.borrow().tabs.show == TabsShow::Always);
    }

    /// Esc. Keys are ours before they are WebKit's, so its own Esc handling
    /// never runs. Returns whether there was anything to leave.
    pub fn exit_fullscreen(&self) -> bool {
        // Cloned out: leaving re-enters us through the view's signal.
        let view = self.fullscreen.borrow().clone();
        let Some(view) = view else {
            return false;
        };
        view.evaluate_javascript(
            "document.exitFullscreen && document.exitFullscreen()",
            None,
            None,
            gtk::gio::Cancellable::NONE,
            |_| {},
        );
        true
    }

    // ---- modes and the status line ---------------------------------------

    pub fn mode(&self) -> Mode {
        self.input.borrow().mode
    }

    pub fn set_mode(self: &Rc<Self>, mode: Mode) {
        self.input.borrow_mut().mode = mode;
        match mode {
            Mode::Sidebar => {
                self.sidebar.set_visible(true);
                self.sidebar.grab_focus();
            }
            Mode::Normal => {
                if let Some(view) = self.active_view() {
                    view.grab_focus();
                }
            }
            _ => {}
        };
        self.refresh_status();
    }

    /// Esc in insert mode: drop the page's focus and come back to normal.
    pub fn blur_and_normalize(self: &Rc<Self>) {
        self.eval_js("document.activeElement && document.activeElement.blur()");
        self.set_mode(Mode::Normal);
    }

    pub fn echo(&self, message: &str) {
        self.show_message(message, false, None);
    }

    pub fn echo_error(&self, message: &str) {
        self.show_message(message, true, None);
    }

    /// An error nobody asked for, so nobody is watching for it: it stays for
    /// a while even though pages are loading.
    pub fn echo_warning(&self, message: &str) {
        self.show_message(message, true, Some(Duration::from_secs(10)));
    }

    /// A notice from startup. It must not displace a complaint about the rc
    /// file, and it has to outlast the first page load to be read at all.
    pub fn echo_notice(&self, message: &str) {
        self.expire_message();
        if self.message.borrow().is_none() {
            self.show_message(message, false, Some(Duration::from_secs(10)));
        }
    }

    fn show_message(&self, text: &str, error: bool, keep: Option<Duration>) {
        *self.message.borrow_mut() = Some(Message {
            text: text.to_string(),
            error,
            keep_until: keep.map(|d| Instant::now() + d),
        });
        self.refresh_status();
    }

    fn expire_message(&self) {
        self.message
            .borrow_mut()
            .take_if(|m| m.keep_until.is_none_or(|until| Instant::now() >= until));
    }

    /// Show the half-typed sequence (`g`, `;`) on the right of the status line.
    pub fn show_pending(&self, pending: &str) {
        self.indicator.set_text(&self.indicator_text(pending));
    }

    fn indicator_text(&self, pending: &str) -> String {
        let n = self.tabs.len();
        let i = self.tabs.active_index().map_or(0, |i| i + 1);
        let mode = self.mode().label();
        format!("{mode} {pending} [{i}/{n}]")
            .trim_start()
            .to_string()
    }

    fn refresh_status(&self) {
        let tab = self.tabs.active();
        let mut error = false;
        let left = if let Some(link) = &*self.hover.borrow() {
            link.clone()
        } else if let Some(message) = &*self.message.borrow() {
            error = message.error;
            message.text.clone()
        } else {
            match &tab {
                Some(tab) if tab.loading() => {
                    let percent = tab.view().estimated_load_progress() * 100.0;
                    format!("{} [{percent:.0}%]", tab.uri())
                }
                Some(tab) => tab.uri(),
                None => String::new(),
            }
        };
        if error {
            self.status.add_css_class("error");
        } else {
            self.status.remove_css_class("error");
        }
        self.status.set_text(&left);
        self.indicator.set_text(&self.indicator_text(""));

        // What the window switcher and the bar show.
        let label = tab.map(|t| t.label()).unwrap_or_default();
        let title = if label.is_empty() {
            crate::APP_NAME.to_string()
        } else {
            format!("{label} — {}", crate::APP_NAME)
        };
        if self.window.title().as_deref() != Some(title.as_str()) {
            self.window.set_title(Some(&title));
        }
    }

    fn update_status(&self, tab: &Tab) {
        if self.is_active(tab) {
            self.expire_message();
            self.refresh_status();
        }
    }

    fn is_active(&self, tab: &Tab) -> bool {
        self.tabs.active().as_ref() == Some(tab)
    }

    /// `tabs.show auto`: flash the sidebar while switching, then fold it away
    /// again — which is what a tiling WM wants.
    fn flash_sidebar(self: &Rc<Self>) {
        if self.config.borrow().tabs.show != TabsShow::Auto || self.fullscreen.borrow().is_some() {
            return;
        }
        self.sidebar.set_visible(true);
        if let Some(id) = self.autohide.borrow_mut().take() {
            id.remove();
        }
        let b = self.clone();
        let id = glib::timeout_add_local_once(std::time::Duration::from_millis(1200), move || {
            b.autohide.borrow_mut().take();
            if b.config.borrow().tabs.show == TabsShow::Auto && b.mode() != Mode::Sidebar {
                b.sidebar.set_visible(false);
            }
        });
        *self.autohide.borrow_mut() = Some(id);
    }

    /// Show the active tab's view and refresh the status line.
    fn sync_active(self: &Rc<Self>) {
        let Some(tab) = self.tabs.active() else {
            self.refresh_status();
            return;
        };
        // Fullscreen belongs to one tab; Esc could not reach it from another.
        if self.fullscreen.borrow().as_ref().is_some_and(|v| v != tab.view()) {
            self.exit_fullscreen();
        }
        // A restored tab holds its URL until it is first looked at.
        self.load_pending(&tab);
        self.stack.set_visible_child(tab.view());
        if self.mode() == Mode::Normal {
            tab.view().grab_focus();
        }
        self.hover.borrow_mut().take();
        self.expire_message();
        self.refresh_status();
        if let Some(index) = self.tabs.active_index() {
            crate::sidebar::reveal(self, index);
        }
        self.flash_sidebar();
    }

    /// Load the address a tab was holding back, if any.
    pub fn load_pending(&self, tab: &Tab) {
        let pending = tab.pending();
        if !pending.is_empty() {
            tab.set_pending("");
            tab.view().load_uri(&pending);
        }
    }

    /// A tab that has not loaded has no favicon of its own, but WebKit
    /// remembers the one from last time.
    pub fn fetch_favicon(&self, tab: &Tab) {
        let database = self
            .session
            .website_data_manager()
            .and_then(|manager| manager.favicon_database());
        let Some(database) = database else {
            return;
        };
        let t = tab.downgrade();
        database.favicon(&tab.uri(), gtk::gio::Cancellable::NONE, move |result| {
            if let (Some(tab), Ok(favicon)) = (t.upgrade(), result) {
                if tab.favicon().is_none() {
                    tab.set_favicon(Some(favicon));
                }
            }
        });
    }

    // ---- the command line -------------------------------------------------

    pub fn show_cmdline(self: &Rc<Self>, prefix: &str, _history: bool) {
        self.cmdline.set_text(prefix);
        self.cmdline.set_visible(true);
        self.cmdline.set_position(-1);
        self.set_mode(Mode::Command);
        self.cmdline.grab_focus();
        self.cmdline.set_position(-1);
        self.history_pos.set(self.history.borrow().len());
    }

    pub fn hide_cmdline(self: &Rc<Self>) {
        self.cmdline.set_visible(false);
        self.cmdline.set_text("");
        self.clear_completions();
        self.set_mode(Mode::Normal);
    }

    // ---- completion ------------------------------------------------------

    fn clear_completions(&self) {
        while let Some(row) = self.completions.first_child() {
            self.completions.remove(&row);
        }
        self.candidates.borrow_mut().clear();
        self.candidate.set(None);
        self.completion_box.set_visible(false);
    }

    /// Offer command names for the first word, bookmarks and history for the
    /// commands that take a URL, open tabs for `buffer`, and option names
    /// after `set`.
    fn update_completions(&self, line: &str) {
        self.clear_completions();
        let (head, rest) = match line.split_once(' ') {
            Some((head, rest)) => (head, Some(rest)),
            None => (line, None),
        };

        let matches: Vec<Candidate> = match rest {
            None => crate::commands::COMMANDS
                .iter()
                .filter(|name| name.starts_with(head))
                .map(Candidate::from)
                .collect(),
            Some(argument) if crate::commands::URL_COMMANDS.contains(&head) => {
                crate::session::suggest(argument, MAX_COMPLETIONS)
                    .into_iter()
                    .map(|page| Candidate {
                        value: page.uri,
                        description: if page.bookmarked {
                            format!("★ {}", page.title)
                        } else {
                            page.title
                        },
                    })
                    .collect()
            }
            Some(argument) if matches!(head, "buffer" | "b") => self.matching_tabs(argument),
            Some(argument) if head == "set" => {
                let needle = argument.trim();
                crate::config::OPTIONS
                    .iter()
                    .filter(|name| name.starts_with(needle))
                    .map(Candidate::from)
                    .collect()
            }
            Some(_) => Vec::new(),
        };

        if matches.is_empty() {
            return;
        }
        for Candidate { value, description } in matches.into_iter().take(MAX_COMPLETIONS) {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 10);
            row.add_css_class("completion-row");
            let left = gtk::Label::builder()
                .label(&value)
                .xalign(0.0)
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .build();
            row.append(&left);
            if !description.is_empty() {
                let right = gtk::Label::builder()
                    .label(&description)
                    .xalign(0.0)
                    .hexpand(true)
                    .ellipsize(gtk::pango::EllipsizeMode::End)
                    .build();
                right.add_css_class("dim");
                row.append(&right);
            }
            self.completions.append(&row);
            self.candidates.borrow_mut().push(value);
        }
        self.completion_box.set_visible(true);
    }

    /// Tabs for `:buffer`, by number, title or address.
    fn matching_tabs(&self, argument: &str) -> Vec<Candidate> {
        let needle = argument.trim().to_lowercase();
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| Candidate {
                value: (i + 1).to_string(),
                description: match tab.title() {
                    title if title.is_empty() => tab.uri(),
                    title => format!("{title} — {}", tab.uri()),
                },
            })
            .filter(|c| c.value == needle || c.description.to_lowercase().contains(&needle))
            .collect()
    }

    /// Tab / Shift-Tab: walk the list and write the choice into the entry.
    fn cycle_completion(&self, delta: i32) {
        let candidates = self.candidates.borrow();
        if candidates.is_empty() {
            return;
        }
        let len = candidates.len() as i32;
        let next = match self.candidate.get() {
            Some(current) => (current as i32 + delta).rem_euclid(len),
            None if delta > 0 => 0,
            None => len - 1,
        };
        self.candidate.set(Some(next as usize));
        if let Some(row) = self.completions.row_at_index(next) {
            self.completions.select_row(Some(&row));
        }

        let line = self.cmdline.text();
        let completed = match line.split_once(' ') {
            Some((head, _)) => format!("{head} {}", candidates[next as usize]),
            None => candidates[next as usize].clone(),
        };
        drop(candidates);
        self.cycling.set(true);
        self.cmdline.set_text(&completed);
        self.cycling.set(false);
        self.cmdline.set_position(-1);
    }

    fn wire_cmdline(self: &Rc<Self>) {
        let b = self.clone();
        self.cmdline.connect_activate(move |entry| {
            let line = entry.text().to_string();
            b.hide_cmdline();
            if !line.trim().is_empty() {
                b.history.borrow_mut().push(line.clone());
                crate::commands::execute(&b, &line, None);
            }
        });

        let b = self.clone();
        self.cmdline.connect_changed(move |entry| {
            if b.cycling.get() {
                return;
            }
            // Typing invalidates whatever the user had cycled to.
            b.candidate.set(None);
            b.update_completions(&entry.text());
        });

        // Esc cancels, Tab cycles completions, Up/Down walk the history.
        let controller = gtk::EventControllerKey::new();
        let b = self.clone();
        controller.connect_key_pressed(move |_, keyval, _, _| match keyval {
            gdk::Key::Escape => {
                b.hide_cmdline();
                glib::Propagation::Stop
            }
            gdk::Key::Tab => {
                b.cycle_completion(1);
                glib::Propagation::Stop
            }
            gdk::Key::ISO_Left_Tab => {
                b.cycle_completion(-1);
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                b.history_step(-1);
                glib::Propagation::Stop
            }
            gdk::Key::Down => {
                b.history_step(1);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        });
        self.cmdline.add_controller(controller);
    }

    fn history_step(&self, delta: i32) {
        let history = self.history.borrow();
        if history.is_empty() {
            return;
        }
        let pos = (self.history_pos.get() as i32 + delta).clamp(0, history.len() as i32);
        self.history_pos.set(pos as usize);
        let text = history.get(pos as usize).cloned().unwrap_or_default();
        self.cmdline.set_text(&text);
        self.cmdline.set_position(-1);
    }

    // ---- views and tabs -----------------------------------------------------

    pub fn session(&self) -> &webkit::NetworkSession {
        &self.session
    }

    pub fn active_view(&self) -> Option<webkit::WebView> {
        self.tabs.active().map(|t| t.view().clone())
    }

    pub fn eval_js(&self, script: &str) {
        if let Some(view) = self.active_view() {
            view.evaluate_javascript(script, None, None, gtk::gio::Cancellable::NONE, |_| {});
        }
    }

    /// Open `target` (a URL, a file, or a search query) somewhere.
    pub fn open(self: &Rc<Self>, target: &str, where_: OpenIn) {
        let uri = crate::urls::resolve(target, &self.config.borrow().search);
        self.view_for(where_).load_uri(&uri);
    }

    /// Follow a link the page handed us, referrer included.
    fn open_request(self: &Rc<Self>, request: &webkit::URIRequest, where_: OpenIn) {
        self.view_for(where_).load_request(request);
    }

    /// The view something should load in, in a new tab if need be.
    fn view_for(self: &Rc<Self>, where_: OpenIn) -> webkit::WebView {
        let active = self.tabs.active();
        if let (OpenIn::Current, Some(tab)) = (where_, active) {
            return tab.view().clone();
        }
        let view = self.new_view(None);
        let at = self.tabs.active_index().map(|i| i + 1);
        self.add_tab(&view, at, where_ != OpenIn::Background);
        view
    }

    /// URLs handed over by a second `browser …` — a link clicked in some
    /// other program, usually.
    pub fn open_from_outside(self: &Rc<Self>, urls: &[String]) {
        for url in urls {
            self.open(url, OpenIn::Tab);
        }
        self.window.present();
    }

    fn new_view(&self, opener: Option<&webkit::WebView>) -> webkit::WebView {
        let builder = webkit::WebView::builder()
            .user_content_manager(&self.content)
            .vexpand(true)
            .hexpand(true);
        let view = match opener {
            // A popup the page opened from script. It talks to its opener
            // (that is how "Sign in with …" reports back), which only works
            // from the same web process; session and context come with it.
            Some(opener) => builder.related_view(opener).build(),
            // Deliberately *not* related otherwise: pages in a process share
            // its main thread, so one busy tab would stall scrolling in every
            // other tab. The shared session and context are what keep cookies
            // and the cache common, not the view.
            None => builder
                .network_session(&self.session)
                .web_context(&self.context)
                .build(),
        };

        if let Some(settings) = webkit::prelude::WebViewExt::settings(&view) {
            settings.set_enable_developer_extras(true);
            settings.set_enable_back_forward_navigation_gestures(false);
            // Back/forward restores from memory instead of refetching.
            settings.set_enable_page_cache(true);
            settings.set_enable_smooth_scrolling(true);
            // Media Source Extensions are what YouTube and most video sites
            // stream through; the capabilities API is how they pick a codec.
            settings.set_enable_mediasource(true);
            settings.set_enable_media_capabilities(true);
            settings.set_enable_webaudio(true);
        }
        view
    }

    /// Create an empty tab and switch to it.
    pub fn new_tab(self: &Rc<Self>, at: Option<u32>) -> Tab {
        let view = self.new_view(None);
        self.add_tab(&view, at, true)
    }

    /// Give a view a tab and wire its signals.
    ///
    /// The view owns these handlers and the tab owns the view, so they only
    /// hold the tab weakly. A strong reference would be a cycle, and closing
    /// the tab would leave its web process running.
    fn add_tab(self: &Rc<Self>, view: &webkit::WebView, at: Option<u32>, select: bool) -> Tab {
        // Into the stack first: inserting into an empty model moves the
        // selection, and its handler expects the view to be a stack child.
        self.stack.add_child(view);
        let tab = self.tabs.insert(view, at);
        crate::downloads::attach(self, view);

        // Keep the model in step with the engine.
        let on_tab = |update: fn(&Rc<Self>, &Tab, &webkit::WebView)| {
            let b = self.clone();
            let t = tab.downgrade();
            move |v: &webkit::WebView| {
                if let Some(tab) = t.upgrade() {
                    update(&b, &tab, v);
                }
            }
        };
        view.connect_title_notify(on_tab(|b, tab, v| {
            tab.set_title(v.title().unwrap_or_default());
            b.update_status(tab);
        }));
        view.connect_uri_notify(on_tab(|b, tab, v| {
            tab.set_uri(v.uri().unwrap_or_default());
            b.update_status(tab);
        }));
        view.connect_is_loading_notify(on_tab(|b, tab, v| {
            tab.set_loading(v.is_loading());
            b.update_status(tab);
        }));
        view.connect_estimated_load_progress_notify(on_tab(|b, tab, _| {
            if b.is_active(tab) {
                b.refresh_status();
            }
        }));
        view.connect_favicon_notify(on_tab(|_, tab, v| tab.set_favicon(v.favicon())));
        // `window.close()`, which sign-in popups finish with.
        view.connect_close(on_tab(|b, tab, _| b.close_from_script(tab)));

        // Domain-specific element hiding has to wait for the document; a
        // finished load is also when the session and history are worth saving.
        let b = self.clone();
        view.connect_load_changed(move |v, event| {
            let uri = v.uri().unwrap_or_default();
            match event {
                webkit::LoadEvent::Committed => {
                    b.hover.borrow_mut().take();
                    crate::adblock::on_load(&b, v, &uri);
                }
                webkit::LoadEvent::Finished => {
                    crate::session::record(&uri, &v.title().unwrap_or_default());
                    b.save_session_soon();
                }
                _ => {}
            }
        });

        let b = self.clone();
        view.connect_mouse_target_changed(move |v, target, _| {
            if b.active_view().as_ref() != Some(v) {
                return;
            }
            let link = target.link_uri().map(String::from);
            if *b.hover.borrow() != link {
                *b.hover.borrow_mut() = link;
                b.refresh_status();
            }
        });

        let b = self.clone();
        view.connect_enter_fullscreen(move |v| {
            b.enter_fullscreen(v);
            false // WebKit does the rest.
        });
        let b = self.clone();
        view.connect_leave_fullscreen(move |_| {
            b.leave_fullscreen();
            false
        });

        let b = self.clone();
        let t = tab.downgrade();
        view.connect_web_process_terminated(move |_, reason| {
            let Some(tab) = t.upgrade() else {
                return;
            };
            if reason == webkit::WebProcessTerminationReason::TerminatedByApi {
                return;
            }
            tab.set_loading(false);
            if b.is_active(&tab) {
                b.leave_fullscreen();
                b.echo_warning("this page crashed — r reloads it");
            } else {
                // Nobody is looking, so load it again when they do.
                tab.set_pending(tab.uri());
            }
        });

        if let Some(find) = view.find_controller() {
            let b = self.clone();
            find.connect_found_text(move |find, count| {
                let text = find.search_text().unwrap_or_default();
                let plural = if count == 1 { "" } else { "es" };
                b.echo(&format!("/{text} — {count} match{plural}"));
            });
            let b = self.clone();
            find.connect_failed_to_find_text(move |find| {
                let text = find.search_text().unwrap_or_default();
                b.echo_error(&format!("/{text} — not found"));
            });
        }

        let b = self.clone();
        view.connect_decide_policy(move |_, decision, kind| b.decide_link(decision, kind));

        // `window.open`: the page gets a real window to talk to, in a tab.
        let b = self.clone();
        let t = tab.downgrade();
        view.connect_create(move |opener, _| {
            let popup = b.new_view(Some(opener));
            let from = t.upgrade();
            let at = from.as_ref().and_then(|t| b.tabs.index_of(t)).map(|i| i + 1);
            let tab = b.add_tab(&popup, at, true);
            tab.set_parent_id(from.map_or(0, |t| t.id()));
            Some(popup.upcast())
        });

        if select {
            if let Some(i) = self.tabs.index_of(&tab) {
                self.tabs.select(i);
            }
        }
        tab
    }

    /// Links that belong in another tab: middle-click and Ctrl-click open in
    /// the background, `target=_blank` in front. Returns whether we took it.
    fn decide_link(
        self: &Rc<Self>,
        decision: &webkit::PolicyDecision,
        kind: webkit::PolicyDecisionType,
    ) -> bool {
        use webkit::PolicyDecisionType::{NavigationAction, NewWindowAction};
        if !matches!(kind, NavigationAction | NewWindowAction) {
            return false;
        }
        let Some(action) = decision
            .downcast_ref::<webkit::NavigationPolicyDecision>()
            .and_then(|d| d.navigation_action())
        else {
            return false;
        };
        // Scripts opening windows go through `create`.
        if action.navigation_type() != webkit::NavigationType::LinkClicked {
            return false;
        }
        let ctrl = action.modifiers() & gdk::ModifierType::CONTROL_MASK.bits() != 0;
        let where_ = if action.mouse_button() == gdk::BUTTON_MIDDLE || ctrl {
            OpenIn::Background
        } else if kind == NewWindowAction {
            OpenIn::Tab
        } else {
            return false;
        };
        let Some(request) = action.request() else {
            return false;
        };
        // `blob:` and `javascript:` only mean something to the page itself.
        let portable = request
            .uri()
            .is_some_and(|uri| ["http:", "https:", "file:"].iter().any(|s| uri.starts_with(s)));
        if !portable {
            return false;
        }
        decision.ignore();
        self.open_request(&request, where_);
        true
    }

    /// A page closed its own window: go back to the tab that opened it.
    fn close_from_script(self: &Rc<Self>, tab: &Tab) {
        let Some(index) = self.tabs.index_of(tab) else {
            return;
        };
        let was_active = self.is_active(tab);
        self.close_tab(index);
        let opener = self.tabs.iter().find(|t| t.id() == tab.parent_id());
        if let (true, Some(i)) = (was_active, opener.and_then(|t| self.tabs.index_of(&t))) {
            self.tabs.select(i);
        }
    }

    /// `d` — close a tab, keeping at least one around so the window stays usable.
    pub fn close_tab(self: &Rc<Self>, index: u32) {
        let Some(tab) = self.tabs.remove(index) else {
            return;
        };
        let view = tab.view();
        let uri = tab.uri();
        if !uri.is_empty() && uri != "about:blank" {
            self.closed.borrow_mut().push(ClosedTab {
                uri,
                index,
                state: view.session_state(),
            });
        }
        if self.fullscreen.borrow().as_ref() == Some(view) {
            self.leave_fullscreen();
            self.window.unfullscreen();
        }
        self.stack.remove(view);
        if self.tabs.is_empty() {
            let home = self.config.borrow().home.clone();
            self.open(&home, OpenIn::Current);
        }
    }

    /// `u` — put back the most recently closed tab, where it was and with its
    /// back/forward list.
    pub fn reopen_closed(self: &Rc<Self>) {
        // Not in the `let else`: the borrow would last until the end of it.
        let closed = self.closed.borrow_mut().pop();
        let Some(closed) = closed else {
            self.echo("no closed tabs");
            return;
        };
        let tab = self.new_tab(Some(closed.index));
        let view = tab.view();
        if let Some(state) = &closed.state {
            view.restore_session_state(state);
        }
        match view.back_forward_list().and_then(|list| list.current_item()) {
            Some(item) => view.go_to_back_forward_list_item(&item),
            None => view.load_uri(&closed.uri),
        }
    }

    /// `:bookmark` — keep this page for completion, or drop it again.
    pub fn toggle_bookmark(&self) -> Result<(), String> {
        let tab = self.tabs.active().ok_or("bookmark: no page")?;
        let uri = tab.uri();
        if uri.is_empty() || uri == "about:blank" {
            return Err("bookmark: nothing to keep here".into());
        }
        let added = crate::session::toggle_bookmark(&uri, &tab.title())?;
        self.echo(&format!(
            "{} {uri}",
            if added { "bookmarked" } else { "removed bookmark" }
        ));
        Ok(())
    }

    /// `<count>gt` and `:tabgoto` — 1-based, with -1 meaning the last tab.
    pub fn goto_tab_absolute(&self, n: i32) {
        let len = self.tabs.len();
        if len == 0 {
            return;
        }
        let index = if n < 0 {
            len as i32 + n
        } else {
            (n - 1).max(0)
        };
        self.tabs.select((index.max(0) as u32).min(len - 1));
    }

    /// `:b` — a number picks a tab, anything else matches title or URL.
    pub fn goto_buffer(&self, arg: &str) -> Result<(), String> {
        if arg.is_empty() {
            return Err("buffer: need a number or a pattern".into());
        }
        if let Ok(n) = arg.parse::<i32>() {
            self.goto_tab_absolute(n);
            return Ok(());
        }
        let needle = arg.to_lowercase();
        let found = (0..self.tabs.len()).find(|&i| {
            self.tabs.nth(i).is_some_and(|t| {
                t.label().to_lowercase().contains(&needle)
                    || t.uri().to_lowercase().contains(&needle)
            })
        });
        match found {
            Some(i) => {
                self.tabs.select(i);
                Ok(())
            }
            None => Err(format!("buffer: no tab matching {arg}")),
        }
    }

    // ---- clipboard, find, input focus -----------------------------------------

    fn clipboard(&self) -> gdk::Clipboard {
        gtk::prelude::WidgetExt::display(&self.window).clipboard()
    }

    pub fn yank_url(&self) {
        let uri = self.tabs.active().map(|t| t.uri()).unwrap_or_default();
        self.yank(&uri);
    }

    pub fn yank(&self, text: &str) {
        self.clipboard().set_text(text);
        self.echo(&format!("yanked {text}"));
    }

    pub fn open_from_clipboard(self: &Rc<Self>, where_: OpenIn) {
        let b = self.clone();
        self.clipboard()
            .read_text_async(gtk::gio::Cancellable::NONE, move |result| {
                if let Ok(Some(text)) = result {
                    b.open(text.as_str(), where_);
                }
            });
    }

    pub fn find(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        *self.find_text.borrow_mut() = text.to_string();
        if let Some(controller) = self.active_view().and_then(|v| v.find_controller()) {
            let options = webkit::FindOptions::CASE_INSENSITIVE | webkit::FindOptions::WRAP_AROUND;
            controller.search(text, options.bits(), u32::MAX);
        }
    }

    pub fn find_step(&self, forward: bool) {
        let Some(controller) = self.active_view().and_then(|v| v.find_controller()) else {
            return;
        };
        if controller.search_text().is_none() {
            let text = self.find_text.borrow().clone();
            if text.is_empty() {
                return;
            }
            self.find(&text);
        }
        if forward {
            controller.search_next();
        } else {
            controller.search_previous();
        }
    }

    pub fn find_finish(&self) {
        if let Some(controller) = self.active_view().and_then(|v| v.find_controller()) {
            controller.search_finish();
        }
    }

    /// `gi` — focus the first text field, preferring one on screen, and go
    /// straight to insert mode. Marking the interaction first matters: the
    /// focus script blurs anything focused before the user has touched the
    /// page, so without it the field lost focus at once and the query typed
    /// next ran as commands (`r` reloading, `t` opening tabs).
    pub fn focus_input(self: &Rc<Self>) {
        let Some(view) = self.active_view() else {
            return;
        };
        let script = r#"(() => {
          const text = new Set(['', 'text', 'search', 'email', 'url', 'password', 'tel', 'number']);
          const fields = [...document.querySelectorAll(
            'input, textarea, [contenteditable=""], [contenteditable="true"], [role="textbox"], [role="searchbox"]'
          )].filter((el) => {
            if (el.tagName === 'INPUT' && !text.has((el.getAttribute('type') || '').toLowerCase())) return false;
            if (el.disabled || el.readOnly) return false;
            const r = el.getBoundingClientRect();
            if (r.width < 2 || r.height < 2) return false;
            const style = getComputedStyle(el);
            return style.visibility !== 'hidden' && style.display !== 'none';
          });
          const onScreen = fields.find((el) => {
            const r = el.getBoundingClientRect();
            return r.bottom > 0 && r.top < innerHeight && r.right > 0 && r.left < innerWidth;
          });
          const el = onScreen || fields[0];
          if (!el) return false;
          if (window.__browserInteracted) window.__browserInteracted();
          el.focus();
          return el === document.activeElement || el.contains(document.activeElement);
        })()"#;
        let b = self.clone();
        view.evaluate_javascript(script, None, None, gtk::gio::Cancellable::NONE, move |result| {
            match result {
                Ok(value) if value.to_boolean() => b.set_mode(Mode::Insert),
                _ => b.echo("no text field on this page"),
            }
        });
    }

    // ---- injected scripts ---------------------------------------------------------

    /// Insert mode follows the page: the script posts a message whenever an
    /// editable element takes or loses focus.
    fn install_focus_tracking(self: &Rc<Self>) {
        self.content
            .register_script_message_handler("focuschange", None);
        self.refresh_user_scripts();

        let b = self.clone();
        self.content
            .connect_script_message_received(Some("focuschange"), move |_, value| {
                let editable = value.to_boolean();
                match (editable, b.mode()) {
                    // Never fight the user's explicit ignore/hint/command mode.
                    (true, Mode::Normal) => b.set_mode(Mode::Insert),
                    (false, Mode::Insert) => b.set_mode(Mode::Normal),
                    _ => {}
                }
            });
    }

    /// Rebuild everything injected into pages: our own scripts, dark mode and
    /// the cosmetic filters. WebKit only offers remove-all, so this is the one
    /// path that may touch the content manager's scripts and stylesheets.
    pub fn refresh_user_scripts(self: &Rc<Self>) {
        self.content.remove_all_scripts();
        self.content.remove_all_style_sheets();
        if self.config.borrow().allow_autofocus {
            self.content.add_script(&user_script(
                "window.__browserAllowAutofocus = true;",
            ));
        }
        self.content.add_script(&user_script(FOCUS_SCRIPT));
        self.content.add_script(&webkit::UserScript::new(
            SCROLL_SCRIPT,
            webkit::UserContentInjectedFrames::TopFrame,
            webkit::UserScriptInjectionTime::Start,
            &[],
            &[],
        ));
        // All frames: YouTube embeds play inside an iframe.
        if self.config.borrow().h264only {
            self.content.add_script(&user_script(H264_SCRIPT));
        }
        let scheme = self.config.borrow().colorscheme;
        crate::dark::apply_color_scheme(scheme);
        crate::dark::install(self);
        crate::adblock::install_stylesheet(self);
        crate::adblock::install_youtube(self);
    }

    /// Reload every tab — needed when injected content changes.
    pub fn reload_all(&self) {
        for tab in self.tabs.iter() {
            tab.view().reload();
        }
    }

    /// Coalesce session writes: a load finishing in any tab rewrites the
    /// whole file, and a restore finishes a dozen of them at once.
    pub fn save_session_soon(self: &Rc<Self>) {
        if self.save_pending.borrow().is_some() {
            return;
        }
        let b = self.clone();
        let id = glib::timeout_add_local_once(std::time::Duration::from_secs(2), move || {
            b.save_pending.borrow_mut().take();
            crate::session::save(&b);
        });
        *self.save_pending.borrow_mut() = Some(id);
    }

    pub fn source_rc(self: &Rc<Self>) {
        self.sourcing.set(true);
        let result = crate::commands::source(self, &config::config_dir().join("rc"));
        self.sourcing.set(false);
        self.config_changed();
        if let Err(message) = result {
            self.echo_warning(&message);
        }
    }
}

fn user_script(source: &str) -> webkit::UserScript {
    webkit::UserScript::new(
        source,
        webkit::UserContentInjectedFrames::AllFrames,
        webkit::UserScriptInjectionTime::Start,
        &[],
        &[],
    )
}
