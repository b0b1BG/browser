use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;
    use std::cell::{Cell, OnceCell, RefCell};

    #[derive(glib::Properties, Default)]
    #[properties(wrapper_type = super::Tab)]
    pub struct Tab {
        #[property(get, set, construct_only)]
        pub id: Cell<u64>,
        #[property(get, set)]
        pub title: RefCell<String>,
        #[property(get, set)]
        pub label: RefCell<String>,
        #[property(get, set)]
        pub uri: RefCell<String>,
        #[property(get, set)]
        pub loading: Cell<bool>,
        #[property(get, set, nullable)]
        pub favicon: RefCell<Option<gdk::Texture>>,
        pub view: OnceCell<webkit::WebView>,
        #[property(get, set)]
        pub pending: RefCell<String>,
        #[property(get, set)]
        pub parent_id: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Tab {
        const NAME: &'static str = "BrowserTab";
        type Type = super::Tab;
    }

    #[glib::derived_properties]
    impl ObjectImpl for Tab {
        fn constructed(&self) {
            self.parent_constructed();
            let refresh = |tab: &super::Tab| {
                let title = tab.title();
                tab.set_label(if title.is_empty() { tab.uri() } else { title });
            };
            self.obj().connect_title_notify(move |t| refresh(t));
            self.obj().connect_uri_notify(move |t| refresh(t));
        }
    }
}

glib::wrapper! {
    pub struct Tab(ObjectSubclass<imp::Tab>);
}

impl Tab {
    fn new(id: u64, view: &webkit::WebView) -> Self {
        let tab: Self = glib::Object::builder().property("id", id).build();
        let _ = tab.imp().view.set(view.clone());
        tab.set_title("new tab");
        tab
    }

    pub fn view(&self) -> &webkit::WebView {
        self.imp().view.get().expect("tab always has a view")
    }

}

pub struct Tabs {
    model: gio::ListStore,
    selection: gtk::SingleSelection,
    next_id: std::cell::Cell<u64>,
}

impl Tabs {
    pub fn new() -> Self {
        let model = gio::ListStore::new::<Tab>();
        let selection = gtk::SingleSelection::builder()
            .model(&model)
            .autoselect(true)
            .can_unselect(false)
            .build();
        Self {
            model,
            selection,
            next_id: std::cell::Cell::new(1),
        }
    }

    pub fn model(&self) -> &gio::ListStore {
        &self.model
    }

    pub fn selection(&self) -> &gtk::SingleSelection {
        &self.selection
    }

    pub fn len(&self) -> u32 {
        self.model.n_items()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn insert(&self, view: &webkit::WebView, at: Option<u32>) -> Tab {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        let tab = Tab::new(id, view);
        match at {
            Some(i) => self.model.insert(i.min(self.len()), &tab),
            None => self.model.append(&tab),
        }
        tab
    }

    pub fn remove(&self, index: u32) -> Option<Tab> {
        let tab = self.nth(index)?;
        self.model.remove(index);
        Some(tab)
    }

    pub fn nth(&self, index: u32) -> Option<Tab> {
        self.model.item(index).and_downcast::<Tab>()
    }

    pub fn active_index(&self) -> Option<u32> {
        let i = self.selection.selected();
        (i != gtk::INVALID_LIST_POSITION).then_some(i)
    }

    pub fn active(&self) -> Option<Tab> {
        self.nth(self.active_index()?)
    }

    pub fn select(&self, index: u32) {
        if index < self.len() {
            self.selection.set_selected(index);
        }
    }

    pub fn select_relative(&self, delta: i32) {
        let n = self.len();
        if n == 0 {
            return;
        }
        let cur = self.active_index().unwrap_or(0) as i32;
        let n_i = n as i32;
        self.select((((cur + delta) % n_i + n_i) % n_i) as u32);
    }

    pub fn index_of(&self, tab: &Tab) -> Option<u32> {
        self.model.find(tab)
    }

    pub fn reorder(&self, from: u32, to: u32) {
        let n = self.len();
        if from >= n || n < 2 {
            return;
        }
        let to = to.min(n - 1);
        if from == to {
            return;
        }
        let was_active = self.active_index() == Some(from);
        let tab = self.nth(from).expect("checked above");
        self.model.remove(from);
        self.model.insert(to, &tab);
        if was_active {
            self.select(to);
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = Tab> + '_ {
        (0..self.len()).filter_map(move |i| self.nth(i))
    }
}

impl Default for Tabs {
    fn default() -> Self {
        Self::new()
    }
}
