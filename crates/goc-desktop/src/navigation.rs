//! What the window may show, what may open in the browser, and what may be
//! downloaded.

use crate::origin::{canonical_http_origin, is_bundled_ui_url, is_reserved_host};
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use url::Url;

/// Which ways to another site lead to the browser. Either way the app's window
/// never goes there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutsideLinks {
    /// Only a link that asks for a new window, as `target="_blank"` does. For
    /// an app that shows what other people write, or frames of other sites.
    NewWindow,
    /// Also an ordinary link and a redirect, such as one to sign in at Google.
    /// The system does not say whether the page or a frame in it is leaving,
    /// so a frame of another site opens the browser too. What an app gets if
    /// it does not say.
    Any,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Goes {
    /// The app's own window: its own page, or the server in use.
    Here,
    /// Another site: opens in the default browser, within [`OutsideOpens`].
    Browser,
    Refused,
}

/// What to do when the window, or a frame in it, is leaving for `target`.
pub fn navigation(target: &Url, active_origin: Option<&str>, links: OutsideLinks) -> Goes {
    if is_bundled_ui_url(target) {
        return Goes::Here;
    }
    match new_window(target, active_origin) {
        Goes::Browser if links == OutsideLinks::NewWindow || active_origin.is_none() => {
            Goes::Refused
        }
        goes => goes,
    }
}

/// What to do when a page asks for a new window, as a `target="_blank"` link
/// does. The app has one window, so nothing ever opens a second one. Only
/// plain web addresses reach the browser: never `mailto:`, `file:`, another
/// scheme, or one with a user name or password.
pub fn new_window(target: &Url, active_origin: Option<&str>) -> Goes {
    if is_bundled_ui_url(target)
        || is_reserved_host(target)
        || canonical_http_origin(target).is_none()
    {
        Goes::Refused
    } else if on_server(target, active_origin) {
        Goes::Here
    } else {
        Goes::Browser
    }
}

/// A file is saved only when it comes from the server in use.
pub fn may_download(source: &Url, active_origin: Option<&str>) -> bool {
    on_server(source, active_origin)
}

fn on_server(url: &Url, active_origin: Option<&str>) -> bool {
    active_origin.is_some() && canonical_http_origin(url).as_deref() == active_origin
}

/// The least time between two outside opens from one server.
const OUTSIDE_GAP: Duration = Duration::from_secs(2);
/// The most outside opens from one server in any minute.
const OUTSIDE_PER_MINUTE: usize = 5;
const MINUTE: Duration = Duration::from_secs(60);

/// The limit on opening outside addresses in the browser. Opening one is for a
/// person's click on a link, but no platform tells the app whether a person
/// clicked (wry 0.58 passes no user gesture), so it is bounded instead: only
/// while the window is in front, and only so often for each server.
#[derive(Default)]
pub struct OutsideOpens {
    opened: HashMap<String, VecDeque<Instant>>,
    noted: HashMap<String, Instant>,
}

impl OutsideOpens {
    /// Takes one outside open from `server`'s page at `now`, or says why not.
    /// A refusal uses up nothing.
    pub fn admit(&mut self, server: &str, focused: bool, now: Instant) -> Result<(), &'static str> {
        if !focused {
            return Err("the window was not in front");
        }
        let times = self.opened.entry(server.to_string()).or_default();
        while times
            .front()
            .is_some_and(|t| now.duration_since(*t) >= MINUTE)
        {
            times.pop_front();
        }
        if times
            .back()
            .is_some_and(|t| now.duration_since(*t) < OUTSIDE_GAP)
        {
            return Err("another opened less than 2 seconds before");
        }
        if times.len() >= OUTSIDE_PER_MINUTE {
            return Err("5 opened in the last minute");
        }
        times.push_back(now);
        Ok(())
    }

    /// Whether a refusal from `server` gets a line in the log: one a minute,
    /// so a page cannot fill the disk.
    pub fn note_refusal(&mut self, server: &str, now: Instant) -> bool {
        match self.noted.get(server) {
            Some(at) if now.duration_since(*at) < MINUTE => false,
            _ => {
                self.noted.insert(server.to_string(), now);
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::origin::launcher_url;
    use OutsideLinks::{Any, NewWindow};

    const SERVER: &str = "https://app.example.org";

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn the_window_stays_on_the_launcher_and_the_server_in_use() {
        for (target, allowed) in [
            ("tauri://localhost/index.html?view=switcher", !cfg!(windows)),
            ("http://tauri.localhost/index.html", cfg!(windows)),
            ("https://tauri.localhost/index.html", false),
            ("https://app.example.org/projects/42", true),
            ("https://github.com/Lipford-Dutch", false),
            ("http://app.example.org/", false),
            ("https://app.example.org:8443/", false),
            ("https://user:pass@app.example.org/", false),
            ("https://app.example.org.evil.example/", false),
            ("javascript:alert(1)", false),
            ("file:///etc/passwd", false),
            ("data:text/html,hi", false),
            ("about:blank", false),
        ] {
            let goes = navigation(&url(target), Some(SERVER), NewWindow);
            assert_eq!(goes == Goes::Here, allowed, "{target}");
            assert_ne!(goes, Goes::Browser, "{target}");
        }
        for links in [NewWindow, Any] {
            // With no server in use, only the launcher.
            let none = |target: &str| navigation(&url(target), None, links);
            assert_eq!(none(launcher_url().as_str()), Goes::Here);
            assert_eq!(none("http://127.0.0.1:4000/"), Goes::Refused);
        }
    }

    #[test]
    fn an_ordinary_link_to_another_site_reaches_the_browser_if_the_app_says_so() {
        for (target, goes) in [
            ("https://app.example.org/a", Goes::Here),
            ("https://accounts.google.com/o/oauth2/auth", Goes::Browser),
            // Another port of this machine is another server.
            ("https://app.example.org:8443/", Goes::Browser),
            ("mailto:sam@example.com", Goes::Refused),
            ("https://user@example.com/", Goes::Refused),
            ("file:///etc/passwd", Goes::Refused),
            ("about:blank", Goes::Refused),
            ("https://tauri.localhost/", Goes::Refused),
        ] {
            assert_eq!(
                navigation(&url(target), Some(SERVER), Any),
                goes,
                "{target}"
            );
        }
    }

    #[test]
    fn new_windows_open_here_or_in_the_browser_and_only_for_web_addresses() {
        for (target, decision) in [
            ("https://app.example.org/a?b=1", Goes::Here),
            ("https://github.com/x", Goes::Browser),
            ("HTTP://Example.com/", Goes::Browser),
            ("https://app.example.org:8443/", Goes::Browser),
            ("tauri://localhost/index.html", Goes::Refused),
            ("http://tauri.localhost/index.html", Goes::Refused),
            ("mailto:sam@example.com", Goes::Refused),
            ("tel:+15555550100", Goes::Refused),
            ("file:///etc/passwd", Goes::Refused),
            ("data:text/html,hi", Goes::Refused),
            ("blob:https://app.example.org/0b2d", Goes::Refused),
            ("javascript:alert(1)", Goes::Refused),
            ("vscode://file/etc/passwd", Goes::Refused),
            ("ms-settings:privacy", Goes::Refused),
            ("https://user@example.com/", Goes::Refused),
            ("https://:pass@example.com/", Goes::Refused),
        ] {
            assert_eq!(new_window(&url(target), Some(SERVER)), decision, "{target}");
        }
        assert_eq!(new_window(&url(SERVER), None), Goes::Browser);
    }

    #[test]
    fn downloads_come_only_from_the_server_in_use() {
        assert!(may_download(
            &url("https://app.example.org/b/1/booking.ics"),
            Some(SERVER)
        ));
        for refused in [
            "https://evil.example/report.pdf",
            "http://app.example.org/report.pdf",
            "https://user:pw@app.example.org/x",
            "blob:https://app.example.org/1234",
            "data:text/plain,hi",
        ] {
            assert!(!may_download(&url(refused), Some(SERVER)), "{refused}");
        }
        assert!(!may_download(&url(SERVER), None));
    }

    #[test]
    fn outside_opens_are_limited_for_each_server() {
        let mut opens = OutsideOpens::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);

        // Only in front, and a refusal uses up nothing.
        assert!(opens.admit(SERVER, false, start).is_err());
        assert!(opens.admit(SERVER, true, start).is_ok());
        assert!(opens.admit(SERVER, true, at(1999)).is_err());
        for n in 1..5 {
            assert!(opens.admit(SERVER, true, at(n * 2000)).is_ok(), "open {n}");
        }
        // The sixth in a minute waits; another server has its own allowance.
        assert!(opens.admit(SERVER, true, at(20_000)).is_err());
        assert!(opens
            .admit("http://127.0.0.1:4000", true, at(20_000))
            .is_ok());
        assert!(opens.admit(SERVER, true, at(60_000)).is_ok());
        assert!(opens.admit(SERVER, true, at(61_999)).is_err());
    }

    #[test]
    fn a_refusal_is_written_down_once_a_minute_for_each_server() {
        let mut opens = OutsideOpens::default();
        let start = Instant::now();
        assert!(opens.note_refusal(SERVER, start));
        assert!(!opens.note_refusal(SERVER, start + Duration::from_secs(59)));
        assert!(opens.note_refusal("http://127.0.0.1:4000", start));
        assert!(opens.note_refusal(SERVER, start + MINUTE));
    }
}
