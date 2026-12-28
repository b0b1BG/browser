// Later phases consume the config/command surface that phase 1 only sketches.
#![allow(dead_code)]

pub const APP_NAME: &str = "browser";

mod adblock;
mod browser;
mod commands;
mod config;
mod dark;
mod downloads;
mod hints;
mod input;
mod session;
mod sidebar;
mod tabs;
mod urls;

use std::cell::RefCell;
use std::rc::Rc;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

const APP_ID: &str = "dev.bobi.browser";

/// URLs given on the command line, e.g. from the .desktop file's `%U`.
fn urls(line: &gio::ApplicationCommandLine) -> Vec<String> {
    let cwd = line.cwd();
    line.arguments()
        .iter()
        .skip(1)
        .map(|argument| argument.to_string_lossy())
        .filter(|argument| !argument.starts_with('-'))
        .map(|argument| urls::from_argument(&argument, cwd.as_deref()))
        .collect()
}

fn main() -> glib::ExitCode {
    // GTK 4.16+ composites with Vulkan on Wayland. On older Intel GPUs that
    // means Mesa's hasvk driver, which Mesa itself reports as incomplete
    // ("Ivy Bridge Vulkan support is incomplete"), and every WebKit frame goes
    // through it. GTK's GL renderer is the mature path there. An explicit
    // GSK_RENDERER (e.g. `GSK_RENDERER=vulkan`) still wins.
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "gl");
    }
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    // This runs in the first instance for every launch, with the arguments of
    // the one just started: a second `browser <url>` adds a tab to the window
    // that is already open.
    let running: Rc<RefCell<Option<Rc<browser::Browser>>>> = Rc::default();
    app.connect_command_line(move |app, line| {
        let urls = urls(line);
        let open = running.borrow().clone().filter(|_| !app.windows().is_empty());
        match open {
            Some(browser) => browser.open_from_outside(&urls),
            None => *running.borrow_mut() = Some(browser::build(app, urls)),
        }
        glib::ExitCode::SUCCESS
    });
    app.run()
}
