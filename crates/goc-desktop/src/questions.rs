//! What a server's page may ask with `confirm` and tell with `alert` on macOS,
//! where the web view leaves that to the app. `mac_questions` shows it.

use crate::downloads::shown;
use crate::origin::canonical_http_origin;
use std::time::{Duration, Instant};
use url::Url;

/// The most characters of a page's text that are shown, and the most lines.
const TEXT_SHOWN: usize = 600;
const LINES_SHOWN: usize = 6;

/// So many times "no" in a row, each question asked within `AGAIN` of the last
/// "no", and the page is not listened to for `QUIET`.
const TIMES: u32 = 3;
const AGAIN: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_secs(30);

/// Keeps a page from asking for ever.
#[derive(Default)]
pub struct Patience {
    refused_at: Option<Instant>,
    refused: u32,
    quiet_until: Option<Instant>,
}

impl Patience {
    /// Whether a question asked at `now` may be shown.
    pub fn may_ask(&mut self, now: Instant) -> bool {
        if self.quiet_until.is_some_and(|until| now < until) {
            return false;
        }
        self.quiet_until = None;
        if !self.refused_at.is_some_and(|at| now - at < AGAIN) {
            self.refused = 0;
        }
        true
    }

    /// True if the page is not listened to from now on.
    pub fn answered(&mut self, yes: bool, now: Instant) -> bool {
        self.refused = if yes { 0 } else { self.refused + 1 };
        self.refused_at = Some(now);
        if self.refused < TIMES {
            return false;
        }
        self.refused = 0;
        self.quiet_until = Some(now + QUIET);
        true
    }
}

/// The page's text: as it is typed, with the first line breaks, and shortened in
/// the middle.
pub fn text(message: &str) -> String {
    let message = message.replace("\r\n", "\n");
    let lines: Vec<String> = message
        .trim()
        .splitn(LINES_SHOWN, '\n')
        .map(|line| shown(&line.replace('\n', " "), usize::MAX))
        .collect();
    let text = lines.join("\n");
    if text.chars().count() <= TEXT_SHOWN {
        text
    } else {
        shown(&text.replace('\n', " "), TEXT_SHOWN)
    }
}

/// Whether a page of this origin, as WebKit gives it, is of the server in use.
pub fn is_on_server(scheme: &str, host: &str, port: isize, active_origin: Option<&str>) -> bool {
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let port = if port == 0 {
        String::new()
    } else {
        format!(":{port}")
    };
    let url = Url::parse(&format!("{scheme}://{host}{port}"));
    let origin = url.ok().and_then(|url| canonical_http_origin(&url));
    origin.is_some() && origin.as_deref() == active_origin
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_that_goes_on_asking_is_not_listened_to_for_a_while() {
        let (start, second) = (Instant::now(), Duration::from_secs(1));
        let mut patience = Patience::default();
        for i in 0..2 {
            assert!(patience.may_ask(start + second * i));
            assert!(!patience.answered(false, start + second * i));
        }
        assert!(patience.may_ask(start + second * 2));
        assert!(patience.answered(false, start + second * 2));
        assert!(!patience.may_ask(start + second * 3));
        assert!(!patience.may_ask(start + second * 31));
        assert!(patience.may_ask(start + second * 32));
        assert!(!patience.answered(false, start + second * 32));
    }

    #[test]
    fn a_person_may_say_no_as_often_as_they_like() {
        let start = Instant::now();
        let mut patience = Patience::default();
        for i in 0..20 {
            let now = start + AGAIN * i;
            assert!(patience.may_ask(now) && !patience.answered(false, now));
        }
        // And a "yes" starts the count again.
        for (i, yes) in [false, false, true, false, false, true]
            .into_iter()
            .enumerate()
        {
            let now = start + AGAIN * 20 + Duration::from_millis(100) * i as u32;
            assert!(patience.may_ask(now) && !patience.answered(yes, now));
        }
    }

    #[test]
    fn the_text_is_plain_and_bounded() {
        assert_eq!(text("Delete <b>it</b> 100%?"), "Delete <b>it</b> 100%?");
        assert_eq!(
            text("Delete?\r\n\r\nIt is gone then.\n"),
            "Delete?\n\nIt is gone then."
        );
        assert_eq!(text("a\0b\u{202e}c\td"), "a\u{fffd}b\u{fffd}c\u{fffd}d");
        assert_eq!(text("1\n2\n3\n4\n5\n6\n7\n8"), "1\n2\n3\n4\n5\n6 7 8");
        assert_eq!(text(""), "");
        let long = text(&format!("start\n{}\nend", "x".repeat(5000)));
        assert_eq!(long.chars().count(), TEXT_SHOWN);
        assert!(long.starts_with("start x") && long.contains("x…x") && long.ends_with("x end"));
    }

    #[test]
    fn only_a_page_of_the_server_in_use_may_ask() {
        let on = |scheme, host, port, active| is_on_server(scheme, host, port, Some(active));
        assert!(on("http", "127.0.0.1", 4000, "http://127.0.0.1:4000"));
        assert!(on("https", "crm.example.com", 0, "https://crm.example.com"));
        assert!(on(
            "https",
            "crm.example.com",
            443,
            "https://crm.example.com"
        ));
        assert!(on("http", "::1", 4000, "http://[::1]:4000"));
        assert!(!on("http", "127.0.0.1", 4001, "http://127.0.0.1:4000"));
        assert!(!on("http", "crm.example.com", 0, "https://crm.example.com"));
        assert!(!on("https", "example.com", 0, "https://crm.example.com"));
        assert!(!on("tauri", "localhost", 0, "http://127.0.0.1:4000"));
        assert!(!is_on_server("", "", 0, None));
        assert!(!is_on_server("tauri", "localhost", 0, None));
    }
}
