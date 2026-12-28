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
    if std::env::var_os("GSK_RENDERER").is_none() {
        std::env::set_var("GSK_RENDERER", "gl");
    }
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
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
