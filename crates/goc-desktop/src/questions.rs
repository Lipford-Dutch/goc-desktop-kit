//! What a server's page may ask with `confirm` and tell with `alert` on macOS,
//! where the web view leaves that to the app. `mac_questions` shows it.

use crate::downloads::shown;
use crate::origin::canonical_http_origin;
use std::time::{Duration, Instant};
use url::Url;

/// The most characters of a page's text that are shown, and the most lines.
const TEXT_SHOWN: usize = 600;
const LINES_SHOWN: usize = 6;

/// So many times "no", or so many messages, in one go, and the page is stopped.
/// Things are in one go when each comes within `AGAIN` of the last one's end: a
/// page does that by itself, a person who clicks in it does not.
const REFUSED: u32 = 3;
const TOLD: u32 = 10;
const AGAIN: Duration = Duration::from_millis(500);
/// For how long it is stopped once the person has read `STOPPED`, which says it.
const QUIET: Duration = Duration::from_secs(30);

/// What the person is told when a page is stopped: from then on its questions
/// are answered with "no" and nobody sees them.
pub const STOPPED: &str = "This page showed too many messages in a row. For the next 30 seconds \
     it cannot show any, and its questions are answered with Cancel. After that it can ask again.";

/// How something on the window ended.
#[derive(Clone, Copy, PartialEq)]
pub enum End {
    Yes,
    No,
    /// An `alert`, which has no answer.
    Read,
}

/// Keeps a page from asking for ever. It counts for one server: what a page of
/// another did says nothing about this one's.
#[derive(Default)]
pub struct Patience {
    server: String,
    ended: Option<Instant>,
    refused: u32,
    told: u32,
    stopped: Option<Stopped>,
}

enum Stopped {
    /// The person is being told.
    Said,
    Until(Instant),
}

impl Patience {
    /// Whether something that a page of `server` asks at `now` may be shown.
    pub fn may_ask(&mut self, server: &str, now: Instant) -> bool {
        if self.server != server {
            *self = Self {
                server: server.into(),
                ..Self::default()
            };
        }
        match self.stopped {
            Some(Stopped::Said) => return false,
            Some(Stopped::Until(until)) if now < until => return false,
            _ => self.stopped = None,
        }
        if !self.ended.is_some_and(|at| now - at < AGAIN) {
            (self.refused, self.told) = (0, 0);
        }
        true
    }

    /// True if the page is stopped now. The person is to be told `STOPPED`.
    pub fn ended(&mut self, end: End, now: Instant) -> bool {
        self.ended = Some(now);
        match end {
            End::Yes => self.refused = 0,
            End::No => self.refused += 1,
            End::Read => self.told += 1,
        }
        let stop = self.refused >= REFUSED || self.told >= TOLD;
        if stop {
            self.stopped = Some(Stopped::Said);
        }
        stop
    }

    /// The person has read that the page is stopped.
    pub fn was_said(&mut self, now: Instant) {
        self.stopped = Some(Stopped::Until(now + QUIET));
        self.ended = None;
    }

    /// The person was not told, or may not have read it: nothing is held back.
    pub fn forget(&mut self) {
        *self = Self::default();
    }
}

/// The page's text: as it is typed, with the first line breaks, and shortened in
/// the middle.
pub fn text(message: &str) -> String {
    let message = message.replace("\r\n", "\n");
    let lines: Vec<String> = message
        .trim()
        .splitn(LINES_SHOWN, '\n')
        .map(|line| shown(&line.replace(['\n', '\t'], " "), usize::MAX))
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

    const HERE: &str = "http://127.0.0.1:4000";
    const SOON: Duration = Duration::from_millis(400);

    /// How many of `ends`, `apart` from each other, are shown before the page is
    /// stopped, and when the last one ended.
    fn shown_of(
        patience: &mut Patience,
        start: Instant,
        apart: Duration,
        ends: &[End],
    ) -> (usize, Instant) {
        let mut now = start;
        for (i, end) in ends.iter().enumerate() {
            if !patience.may_ask(HERE, now) {
                return (i, now);
            }
            patience.ended(*end, now);
            now += apart;
        }
        (ends.len(), now)
    }

    #[test]
    fn a_page_that_goes_on_asking_is_stopped_after_the_person_was_told() {
        for (end, times) in [(End::No, 3), (End::Read, 10)] {
            let mut patience = Patience::default();
            let (shown, now) = shown_of(&mut patience, Instant::now(), SOON, &[end; 20]);
            assert_eq!(shown, times);
            // However long that is on the window, and then for half a minute.
            let read = now + QUIET * 10;
            assert!(!patience.may_ask(HERE, read));
            patience.was_said(read);
            assert!(!patience.may_ask(HERE, read + QUIET - SOON));
            assert!(patience.may_ask(HERE, read + QUIET));
            assert!(!patience.ended(end, read + QUIET));
        }
        assert!(STOPPED.contains(&format!("{} seconds", QUIET.as_secs())));
    }

    #[test]
    fn a_page_that_asks_and_tells_by_turns_is_stopped_too() {
        let mut patience = Patience::default();
        let turns = [End::No, End::Read].repeat(10);
        assert_eq!(shown_of(&mut patience, Instant::now(), SOON, &turns).0, 5);
        // A "yes" is an answer the page may go on from, but not with messages for
        // ever.
        let mut patience = Patience::default();
        let turns = [End::Yes, End::Read].repeat(20);
        assert_eq!(shown_of(&mut patience, Instant::now(), SOON, &turns).0, 20);
        let mut patience = Patience::default();
        let turns = [End::No, End::No, End::Yes].repeat(10);
        assert_eq!(shown_of(&mut patience, Instant::now(), SOON, &turns).0, 30);
    }

    #[test]
    fn a_person_is_never_stopped() {
        // Delete, Cancel, "Nothing was deleted", and again.
        for turns in [vec![End::No; 30], [End::No, End::Read].repeat(15)] {
            let mut patience = Patience::default();
            let shown = shown_of(&mut patience, Instant::now(), AGAIN, &turns).0;
            assert_eq!(shown, 30);
        }
        // The message comes at once, and the next click as fast as one can.
        let (mut patience, mut now) = (Patience::default(), Instant::now());
        for _ in 0..20 {
            for (end, later) in [(End::No, Duration::ZERO), (End::Read, AGAIN)] {
                assert!(patience.may_ask(HERE, now));
                assert!(!patience.ended(end, now));
                now += later;
            }
        }
    }

    #[test]
    fn a_stopped_page_stops_no_other_server() {
        let mut patience = Patience::default();
        let now = shown_of(&mut patience, Instant::now(), SOON, &[End::No; 9]).1;
        patience.was_said(now);
        assert!(!patience.may_ask(HERE, now));
        assert!(patience.may_ask("https://crm.example.com", now));
        // Nor does it if the person could not read why.
        let mut patience = Patience::default();
        let now = shown_of(&mut patience, Instant::now(), SOON, &[End::No; 9]).1;
        patience.forget();
        assert!(patience.may_ask(HERE, now));
    }

    #[test]
    fn the_text_is_plain_and_bounded() {
        assert_eq!(text("Delete <b>it</b> 100%?"), "Delete <b>it</b> 100%?");
        assert_eq!(
            text("Delete?\r\n\r\nIt is gone then.\n"),
            "Delete?\n\nIt is gone then."
        );
        assert_eq!(text("a\0b\u{202e}c\td"), "a\u{fffd}b\u{fffd}c d");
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
