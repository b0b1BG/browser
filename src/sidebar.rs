//! Vertical tabs: a `ListView` bound straight to the tab model, so rows follow
//! the `Tab` properties that the WebView signals write into.

use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use crate::browser::Browser;

use std::cell::Cell;
use std::rc::Rc;

use crate::tabs::{Tab, Tabs};

/// Width of an icon-only row: favicon plus its padding.
pub const ICON_WIDTH: i32 = 34;

pub fn build(tabs: &Rc<Tabs>, labels: &Rc<Cell<bool>>) -> gtk::Widget {
    let view = gtk::ListView::builder()
        .model(tabs.selection())
        .factory(&factory(tabs, labels))
        .single_click_activate(true)
        .build();
    view.add_css_class("tabs");

    let scroller = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .child(&view)
        .build();
    scroller.add_css_class("sidebar");
    scroller.upcast()
}

/// Rows are rebuilt wholesale when `tabs.labels` changes — a new factory is
/// the only way to make the ListView drop its recycled rows.
pub fn refresh(browser: &Rc<Browser>, tabs: &Rc<Tabs>, labels: &Rc<Cell<bool>>) {
    if let Some(view) = list_view(browser) {
        view.set_factory(Some(&factory(tabs, labels)));
    }
}

fn factory(tabs: &Rc<Tabs>, labels: &Rc<Cell<bool>>) -> gtk::SignalListItemFactory {
    let factory = gtk::SignalListItemFactory::new();
    let model = tabs.clone();
    let labels = labels.clone();

    // Everything is wired with property expressions at setup time, so rows
    // survive ListView recycling without us tracking handler ids.
    factory.connect_setup(move |_, item| {
        let item = item
            .downcast_ref::<gtk::ListItem>()
            .expect("list item factory");

        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        row.add_css_class("tab-row");

        let show_labels = labels.get();
        let favicon = gtk::Image::builder()
            .pixel_size(16)
            .hexpand(!show_labels)
            .build();
        let title = gtk::Label::builder()
            .visible(show_labels)
            .xalign(0.0)
            .hexpand(true)
            .single_line_mode(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let spinner = gtk::Spinner::new();

        row.append(&favicon);
        if show_labels {
            row.append(&title);
            row.append(&spinner);
        }
        item.set_child(Some(&row));

        let tab = item.property_expression("item");
        // A page without an icon still needs something to click on.
        let fallback = fallback_icon();
        tab.chain_property::<Tab>("favicon")
            .chain_closure_with_callback(move |values| {
                let icon = values[1].get::<Option<gdk::Texture>>().ok().flatten();
                icon.map(|icon| icon.upcast()).unwrap_or_else(|| fallback.clone())
            })
            .bind(&favicon, "paintable", gtk::Widget::NONE);
        if show_labels {
            tab.chain_property::<Tab>("label")
                .bind(&title, "label", gtk::Widget::NONE);
            tab.chain_property::<Tab>("loading")
                .bind(&spinner, "spinning", gtk::Widget::NONE);
            tab.chain_property::<Tab>("loading")
                .bind(&spinner, "visible", gtk::Widget::NONE);
        } else {
            // Without a title there is nowhere to put a spinner, so the row
            // dims itself while the page loads.
            tab.chain_property::<Tab>("label")
                .bind(&row, "tooltip-text", gtk::Widget::NONE);
            tab.chain_property::<Tab>("loading")
                .chain_closure_with_callback(|values| {
                    if values[1].get().unwrap_or(false) { 0.4f64 } else { 1.0 }
                })
                .bind(&favicon, "opacity", gtk::Widget::NONE);
        }

        // Drag a row onto another to reorder; the row's own position is read
        // at drag time, so it stays right as the list changes underneath.
        let source = gtk::DragSource::builder()
            .actions(gdk::DragAction::MOVE)
            .build();
        let dragged = item.clone();
        source.connect_prepare(move |_, _, _| {
            let position = dragged.position();
            (position != gtk::INVALID_LIST_POSITION)
                .then(|| gdk::ContentProvider::for_value(&(position as u64).to_value()))
        });
        row.add_controller(source);

        let target = gtk::DropTarget::new(glib::Type::U64, gdk::DragAction::MOVE);
        let dropped = item.clone();
        let tabs = model.clone();
        target.connect_drop(move |_, value, _, _| {
            let Ok(from) = value.get::<u64>() else {
                return false;
            };
            let to = dropped.position();
            if to == gtk::INVALID_LIST_POSITION {
                return false;
            }
            tabs.reorder(from as u32, to);
            true
        });
        row.add_controller(target);
    });

    factory
}

/// A generic page icon, in the sidebar's own text colour.
fn fallback_icon() -> gdk::Paintable {
    let display = gdk::Display::default().expect("a window needs a display");
    gtk::IconTheme::for_display(&display)
        .lookup_icon(
            "text-html-symbolic",
            &["text-x-generic-symbolic", "text-x-generic"],
            16,
            1,
            gtk::TextDirection::None,
            gtk::IconLookupFlags::empty(),
        )
        .upcast()
}

/// Scroll the active tab's row into view.
pub fn reveal(browser: &Rc<Browser>, index: u32) {
    if let Some(view) = list_view(browser) {
        view.scroll_to(index, gtk::ListScrollFlags::NONE, None);
    }
}

fn list_view(browser: &Rc<Browser>) -> Option<gtk::ListView> {
    browser
        .sidebar
        .downcast_ref::<gtk::ScrolledWindow>()?
        .child()
        .and_downcast::<gtk::ListView>()
}

/// Mouse behaviour: click switches tab (the selection model does that for us),
/// middle-click closes.
pub fn wire(browser: &Rc<Browser>) {
    let Some(list) = list_view(browser) else {
        return;
    };

    let b = browser.clone();
    list.connect_activate(move |_, _| b.set_mode(crate::input::Mode::Normal));

    let middle = gtk::GestureClick::builder().button(gdk::BUTTON_MIDDLE).build();
    let b = browser.clone();
    let view = list.clone();
    middle.connect_pressed(move |_, _, x, y| {
        if let Some(index) = row_at(&view, x, y) {
            b.close_tab(index);
        }
    });
    list.add_controller(middle);
}

/// Which row is under the pointer. ListView has no hit-test, so we walk the
/// rows and compare allocations.
fn row_at(list: &gtk::ListView, x: f64, y: f64) -> Option<u32> {
    let mut child = list.first_child();
    let mut index = 0u32;
    while let Some(widget) = child {
        if let Some(bounds) = widget.compute_bounds(list) {
            if bounds.contains_point(&gtk::graphene::Point::new(x as f32, y as f32)) {
                return Some(index);
            }
        }
        child = widget.next_sibling();
        index += 1;
    }
    None
}
