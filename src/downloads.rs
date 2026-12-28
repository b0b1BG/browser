//! Downloads, and the rule that PDFs are files rather than pages.
//!
//! A response whose MIME type is `application/pdf` is turned into a download
//! in `decide-policy`, before anything renders — which also keeps WebKit's
//! built-in PDF viewer out of the way. Destinations are chosen without a
//! prompt and progress goes to the status line.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::glib;
use webkit::prelude::*;

use crate::browser::Browser;

/// MIME types that always go to disk.
const DOWNLOAD_TYPES: &[&str] = &["application/pdf", "application/x-pdf"];

/// Per-download bookkeeping for the status line.
#[derive(Default)]
struct Progress {
    name: String,
    received: u64,
    /// The last percentage reported; data arrives far more often than it moves.
    percent: Option<u64>,
    failed: bool,
}

/// Session-wide: every download, however it starts, lands here.
pub fn init(browser: &Rc<Browser>) {
    let b = browser.clone();
    browser.session().connect_download_started(move |_, download| {
        let state = Rc::new(RefCell::new(Progress::default()));

        let browser = b.clone();
        let shared = state.clone();
        download.connect_decide_destination(move |download, suggested| {
            let directory = browser.config.borrow().download_dir.clone();
            let _ = std::fs::create_dir_all(&directory);
            let path = unique_path(&directory, suggested);
            shared.borrow_mut().name = file_name(&path);
            download.set_destination(&path.display().to_string());
            browser.echo(&format!("downloading {}", shared.borrow().name));
            true
        });

        let browser = b.clone();
        let shared = state.clone();
        download.connect_received_data(move |download, length| {
            let mut progress = shared.borrow_mut();
            progress.received += length;
            let percent = (download.estimated_progress() * 100.0).round() as u64;
            if progress.percent.replace(percent) == Some(percent) {
                return;
            }
            browser.echo(&format!(
                "{} {percent}% ({})",
                progress.name,
                human(progress.received)
            ));
        });

        let browser = b.clone();
        let shared = state.clone();
        download.connect_finished(move |download| {
            let progress = shared.borrow();
            // Also emitted after a failure, which has been reported already.
            if progress.failed {
                return;
            }
            // A dropped connection counts as finished to WebKit, but the
            // server said how much there should be.
            let expected = download.response().map_or(0, |r| r.content_length());
            if progress.received < expected {
                browser.echo_error(&format!(
                    "incomplete download: {} ({} of {})",
                    progress.name,
                    human(progress.received),
                    human(expected)
                ));
                return;
            }
            browser.echo(&format!("downloaded {}", progress.name));
        });

        let browser = b.clone();
        let shared = state.clone();
        download.connect_failed(move |_, error| {
            shared.borrow_mut().failed = true;
            browser.echo_error(&format!("download failed: {} — {error}", shared.borrow().name));
        });
    });
}

/// Per view: intercept responses we refuse to render.
pub fn attach(_browser: &Rc<Browser>, view: &webkit::WebView) {
    view.connect_decide_policy(|_, decision, kind| {
        if kind != webkit::PolicyDecisionType::Response {
            return false;
        }
        let Some(response) = decision.downcast_ref::<webkit::ResponsePolicyDecision>() else {
            return false;
        };
        let mime = response
            .response()
            .and_then(|r| r.mime_type())
            .unwrap_or_default()
            .to_lowercase();
        let forced = DOWNLOAD_TYPES.iter().any(|t| mime == *t);
        // Anything WebKit can't render would otherwise be a blank page.
        if forced || !response.is_mime_type_supported() {
            decision.download();
            return true;
        }
        false
    });
}

/// `name.pdf`, `name-1.pdf`, … — never silently overwrite.
fn unique_path(directory: &Path, suggested: &str) -> PathBuf {
    let suggested = sanitize(suggested);
    let candidate = directory.join(&suggested);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(&suggested)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "download".into());
    let extension = Path::new(&suggested)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    for n in 1..1000 {
        let candidate = directory.join(format!("{stem}-{n}{extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    directory.join(format!("{stem}-{}{extension}", glib::random_int()))
}

/// A server-suggested name must not escape the download directory.
fn sanitize(suggested: &str) -> String {
    let name = suggested
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("download")
        .trim();
    if name.is_empty() || name == "." || name == ".." {
        "download".to_string()
    } else {
        name.to_string()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
