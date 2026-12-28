use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::browser::Browser;
use crate::config;

const HISTORY_LIMIT: usize = 5000;

pub type Entry = (String, String);

thread_local! {
    static HISTORY: RefCell<Option<Vec<Entry>>> = const { RefCell::new(None) };
    static BOOKMARKS: RefCell<Option<Vec<Entry>>> = const { RefCell::new(None) };
}

fn session_path() -> PathBuf {
    config::data_dir().join("session")
}

fn history_path() -> PathBuf {
    config::data_dir().join("history")
}

fn bookmarks_path() -> PathBuf {
    config::data_dir().join("bookmarks")
}

fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, contents)?;
    std::fs::rename(&temporary, path)
}

fn one_line(text: &str) -> String {
    text.replace(['\t', '\n', '\r'], " ")
}


struct SavedTab {
    parent: u64,
    uri: String,
    title: String,
}

fn format_session(active: usize, tabs: &[SavedTab]) -> String {
    let mut out = format!("{active}\n");
    for tab in tabs {
        out.push_str(&format!("{}\t{}\t{}\n", tab.parent, tab.uri, one_line(&tab.title)));
    }
    out
}

fn parse_session(text: &str) -> (usize, Vec<SavedTab>) {
    let mut lines = text.lines();
    let active = lines.next().unwrap_or("0").trim().parse().unwrap_or(0);
    let tabs: Vec<SavedTab> = lines
        .filter_map(|line| {
            let (parent, rest) = line.split_once('\t').unwrap_or(("0", line));
            let (uri, title) = rest.split_once('\t').unwrap_or((rest, ""));
            (!uri.is_empty()).then(|| SavedTab {
                parent: parent.parse().unwrap_or(0),
                uri: uri.to_string(),
                title: title.to_string(),
            })
        })
        .collect();
    (active.min(tabs.len().saturating_sub(1)), tabs)
}

pub fn save(browser: &Rc<Browser>) {
    let selected = browser.tabs.active_index().unwrap_or(0) as usize;
    let mut active = 0;
    let mut tabs = Vec::new();
    for (i, tab) in browser.tabs.iter().enumerate() {
        let uri = tab.uri();
        if uri.is_empty() || uri == "about:blank" {
            continue;
        }
        if i <= selected {
            active = tabs.len();
        }
        tabs.push(SavedTab {
            parent: tab.parent_id(),
            uri,
            title: tab.title(),
        });
    }
    let _ = write_atomic(&session_path(), &format_session(active, &tabs));
}

pub fn restore(browser: &Rc<Browser>) -> bool {
    if !browser.config.borrow().restore_session {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(session_path()) else {
        return false;
    };
    let (active, saved) = parse_session(&text);
    if saved.is_empty() {
        return false;
    }

    for entry in &saved {
        let tab = browser.new_tab(None);
        tab.set_parent_id(entry.parent);
        tab.set_uri(entry.uri.as_str());
        tab.set_title(entry.title.as_str());
        tab.set_pending(entry.uri.as_str());
        browser.fetch_favicon(&tab);
    }
    browser.tabs.select(active as u32);
    if let Some(tab) = browser.tabs.nth(active as u32) {
        browser.load_pending(&tab);
    }
    true
}


pub fn record(uri: &str, title: &str) {
    if uri.is_empty() || uri.starts_with("about:") || uri.starts_with("file:") {
        return;
    }
    let entry = (uri.to_string(), one_line(title));
    with_history(|_| ());
    let _ = std::fs::create_dir_all(config::data_dir());
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(history_path())
    {
        let _ = file.write_all(format!("{}\t{}\n", entry.0, entry.1).as_bytes());
    }
    HISTORY.with_borrow_mut(|history| {
        if let Some(history) = history {
            history.retain(|(known, _)| *known != entry.0);
            history.insert(0, entry);
            history.truncate(HISTORY_LIMIT);
        }
    });
}

fn with_history<R>(f: impl FnOnce(&[Entry]) -> R) -> R {
    HISTORY.with_borrow_mut(|history| {
        f(history.get_or_insert_with(|| {
            parse_entries(&std::fs::read_to_string(history_path()).unwrap_or_default())
        }))
    })
}

fn parse_entries(text: &str) -> Vec<Entry> {
    let mut seen = HashSet::new();
    text.lines()
        .rev()
        .map(|line| line.split_once('\t').unwrap_or((line, "")))
        .filter(|(uri, _)| !uri.is_empty() && seen.insert(uri.to_string()))
        .take(HISTORY_LIMIT)
        .map(|(uri, title)| (uri.to_string(), title.to_string()))
        .collect()
}

fn format_entries(entries: &[Entry]) -> String {
    entries
        .iter()
        .rev()
        .map(|(uri, title)| format!("{uri}\t{title}\n"))
        .collect()
}

pub fn compact() {
    with_history(|entries| {
        if !entries.is_empty() {
            let _ = write_atomic(&history_path(), &format_entries(entries));
        }
    });
}


fn with_bookmarks<R>(f: impl FnOnce(&mut Vec<Entry>) -> R) -> R {
    BOOKMARKS.with_borrow_mut(|bookmarks| {
        f(bookmarks.get_or_insert_with(|| {
            parse_entries(&std::fs::read_to_string(bookmarks_path()).unwrap_or_default())
        }))
    })
}

pub fn toggle_bookmark(uri: &str, title: &str) -> Result<bool, String> {
    with_bookmarks(|bookmarks| {
        let mut changed = bookmarks.clone();
        changed.retain(|(known, _)| known != uri);
        let added = changed.len() == bookmarks.len();
        if added {
            changed.insert(0, (uri.to_string(), one_line(title)));
        }
        write_atomic(&bookmarks_path(), &format_entries(&changed))
            .map_err(|e| format!("bookmark: {e}"))?;
        *bookmarks = changed;
        Ok(added)
    })
}


pub struct Suggestion {
    pub uri: String,
    pub title: String,
    pub bookmarked: bool,
}

pub fn suggest(query: &str, limit: usize) -> Vec<Suggestion> {
    let bookmarks = with_bookmarks(|b| b.clone());
    with_history(|history| rank(query, &bookmarks, history, limit))
}

fn rank(query: &str, bookmarks: &[Entry], history: &[Entry], limit: usize) -> Vec<Suggestion> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let kept: HashSet<&str> = bookmarks.iter().map(|(uri, _)| uri.as_str()).collect();

    let mut found: Vec<(bool, bool, &Entry)> = bookmarks
        .iter()
        .map(|entry| (true, entry))
        .chain(
            history
                .iter()
                .filter(|(uri, _)| !kept.contains(uri.as_str()))
                .map(|entry| (false, entry)),
        )
        .filter_map(|(bookmarked, entry)| {
            let uri = entry.0.to_lowercase();
            let title = entry.1.to_lowercase();
            words
                .iter()
                .all(|word| uri.contains(word) || title.contains(word))
                .then(|| (bare(&uri).starts_with(&query), bookmarked, entry))
        })
        .collect();
    found.sort_by_key(|(prefix, bookmarked, _)| (!prefix, !bookmarked));
    found
        .into_iter()
        .take(limit)
        .map(|(_, bookmarked, (uri, title))| Suggestion {
            uri: uri.clone(),
            title: title.clone(),
            bookmarked,
        })
        .collect()
}

fn bare(uri: &str) -> &str {
    let rest = uri.split_once("://").map_or(uri, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

pub fn clear_cache(browser: &Rc<Browser>) {
    let mut freed = 0u64;
    for name in ["WebKitCache", "CacheStorage"] {
        let path = config::cache_dir().join(name);
        freed += dir_size(&path);
        let _ = std::fs::remove_dir_all(&path);
    }
    browser.echo(&format!(
        "cleared {} MiB of cache — effective after a restart",
        freed / (1024 * 1024)
    ));
}

fn dir_size(path: &std::path::Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(_) => e.metadata().map(|m| m.len()).unwrap_or(0),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(uri: &str, title: &str) -> Entry {
        (uri.into(), title.into())
    }

    fn uris(query: &str, bookmarks: &[Entry], history: &[Entry]) -> Vec<String> {
        rank(query, bookmarks, history, 10).into_iter().map(|s| s.uri).collect()
    }

    #[test]
    fn session_round_trips() {
        let tabs = [
            SavedTab { parent: 0, uri: "https://a/".into(), title: "A\ttab\nname".into() },
            SavedTab { parent: 1, uri: "https://b/".into(), title: String::new() },
        ];
        let (active, parsed) = parse_session(&format_session(1, &tabs));
        assert_eq!((active, parsed.len()), (1, 2));
        assert_eq!(parsed[0].title, "A tab name");
        assert_eq!((parsed[1].parent, parsed[1].uri.as_str()), (1, "https://b/"));
    }

    #[test]
    fn session_reads_the_old_format_and_junk() {
        let (active, tabs) = parse_session("7\n0\thttps://a/\n0\thttps://b/\n");
        assert_eq!((active, tabs.len()), (1, 2));
        assert_eq!((tabs[0].uri.as_str(), tabs[0].title.as_str()), ("https://a/", ""));
        assert!(parse_session("").1.is_empty());
        assert!(parse_session("x\n\n").1.is_empty());
    }

    #[test]
    fn entries_are_newest_first_and_unique() {
        let entries = parse_entries("u1\told\nu2\tb\nu1\tnew\n");
        assert_eq!(entries, [entry("u1", "new"), entry("u2", "b")]);
        assert_eq!(parse_entries(&format_entries(&entries)), entries);
    }

    #[test]
    fn suggestions_match_every_word_and_rank() {
        let history = [
            entry("https://x.org/?ref=git", "newest"),
            entry("https://www.github.com/", "Code host"),
            entry("https://y.org/", "git manual"),
        ];
        let bookmarks = [entry("https://z.org/", "My git notes")];
        assert_eq!(
            uris("git", &bookmarks, &history),
            ["https://www.github.com/", "https://z.org/", "https://x.org/?ref=git", "https://y.org/"]
        );
        assert_eq!(uris("manual y.org", &bookmarks, &history), ["https://y.org/"]);
        assert!(uris("git nothing", &bookmarks, &history).is_empty());
    }

    #[test]
    fn a_bookmarked_page_is_listed_once() {
        let page = [entry("https://a/", "A")];
        assert_eq!(uris("", &page, &page), ["https://a/"]);
    }
}
