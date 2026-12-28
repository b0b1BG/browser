//! Turning what was typed into an address: a URL, a local file, or a search.

use std::path::Path;

use gtk::gio;
use gtk::glib;
use gtk::prelude::*;

/// Schemes that are complete without `//`.
const BARE_SCHEMES: &[&str] = &["about:", "file:", "data:", "view-source:"];

/// Resolve `target` to something loadable; `search` is the engine's URL with
/// `%s` where the query goes.
pub fn resolve(target: &str, search: &str) -> String {
    let t = target.trim();
    if t.is_empty() {
        return "about:blank".into();
    }
    if has_scheme(t) {
        return t.into();
    }
    if let Some(uri) = existing_file(t) {
        return uri;
    }
    if let Some(scheme) = implied_scheme(t) {
        return format!("{scheme}://{t}");
    }
    search.replace("%s", &glib::Uri::escape_string(t, None, true))
}

/// An argument from the shell: also accepts a path relative to `cwd`, which
/// is the caller's directory and not necessarily ours.
pub fn from_argument(argument: &str, cwd: Option<&Path>) -> String {
    if !has_scheme(argument) {
        if let Some(path) = cwd.map(|cwd| cwd.join(argument)).filter(|p| p.exists()) {
            return gio::File::for_path(path).uri().to_string();
        }
    }
    argument.to_string()
}

fn has_scheme(t: &str) -> bool {
    if BARE_SCHEMES.iter().any(|s| t.starts_with(s)) {
        return true;
    }
    // `why does http://x fail` is a search, so the scheme has to come first.
    t.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// `/etc/hosts` or `~/notes.html`, if there is such a file.
fn existing_file(t: &str) -> Option<String> {
    let path = match t.strip_prefix("~/") {
        Some(rest) => glib::home_dir().join(rest),
        None if t.starts_with('/') => t.into(),
        None => return None,
    };
    path.exists()
        .then(|| gio::File::for_path(path).uri().to_string())
}

/// The scheme a bare host should get, or `None` if this is not a host at all.
/// Local servers rarely speak TLS, so those get plain http.
fn implied_scheme(t: &str) -> Option<&'static str> {
    if t.contains(char::is_whitespace) {
        return None;
    }
    let authority = t.split(['/', '?', '#']).next().unwrap_or(t);
    if authority.starts_with('[') && authority.contains("]") {
        return Some("http"); // an IPv6 literal
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok());
    if host.is_empty() || !port_ok {
        return None;
    }
    if host == "localhost" || host.ends_with(".localhost") || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return Some("http");
    }
    // `nas:8080` — a name on the local network.
    if port.is_some() && !host.contains('.') {
        return Some("http");
    }
    let (rest, tld) = host.rsplit_once('.')?;
    // `3.14` and `wait...` are not hosts.
    let plausible = tld.len() >= 2
        && !tld.starts_with(|c: char| c.is_ascii_digit())
        && rest.split('.').all(|label| !label.is_empty());
    plausible.then_some("https")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(t: &str) -> String {
        resolve(t, "https://s/?q=%s")
    }

    #[test]
    fn urls_pass_through() {
        for u in ["https://a.b/c d", "about:blank", "file:///x", "data:text/html,hi", "http://localhost"] {
            assert_eq!(r(u), u);
        }
        assert_eq!(r("  "), "about:blank");
    }

    #[test]
    fn hosts_get_a_scheme() {
        assert_eq!(r("example.com"), "https://example.com");
        assert_eq!(r("example.com:8443/x?y=1.2"), "https://example.com:8443/x?y=1.2");
        assert_eq!(r("пример.бг"), "https://пример.бг");
    }

    #[test]
    fn local_hosts_get_plain_http() {
        for h in ["localhost", "localhost:3000/a", "app.localhost:80", "192.168.1.1", "127.0.0.1:8080", "nas:8080", "[::1]:3000"] {
            assert_eq!(r(h), format!("http://{h}"));
        }
    }

    #[test]
    fn the_rest_is_a_search() {
        assert_eq!(r("rust borrow checker"), "https://s/?q=rust%20borrow%20checker");
        assert_eq!(r("why does http://x fail"), "https://s/?q=why%20does%20http%3A%2F%2Fx%20fail");
        assert_eq!(r("3.14"), "https://s/?q=3.14");
        assert_eq!(r("wait..."), "https://s/?q=wait...");
        assert_eq!(r("std::fs"), "https://s/?q=std%3A%3Afs");
        assert_eq!(r("/no/such/file"), "https://s/?q=%2Fno%2Fsuch%2Ffile");
        assert_eq!(r("a&b"), "https://s/?q=a%26b");
    }

    #[test]
    fn files_open() {
        let dir = std::env::temp_dir().join(format!("browser urls {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a b.html"), "x").unwrap();
        let uri = r(&dir.join("a b.html").display().to_string());
        assert!(uri.starts_with("file:///") && uri.ends_with("a%20b.html"), "{uri}");
        assert_eq!(from_argument("a b.html", Some(&dir)), uri);
        assert_eq!(from_argument("example.com", Some(&dir)), "example.com");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
