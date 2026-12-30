//! Where a download goes, what it is called there, and what is said when it
//! fails.

use crate::app::{main_window, AppState};
use crate::files::system_program;
use crate::navigation::may_download;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use url::Url;

const TITLE: &str = "Download failed";
/// The most message boxes in any minute, so that a page whose downloads all
/// fail cannot keep a person from the window.
const BOXES: usize = 3;
const MINUTE: Duration = Duration::from_secs(60);
/// The most characters of a file's name a message shows.
const NAME_SHOWN: usize = 60;

/// A download that has not ended.
struct Pending {
    url: Url,
    /// Where it goes. No other gets this name meanwhile.
    file: PathBuf,
    /// Its name before it was given a number.
    name: String,
    /// It could not begin, and the person knows.
    told: bool,
}

/// A message that has not been shown.
struct Message {
    /// The address of the download. It is only for as long as the window shows
    /// that server.
    source: Url,
    name: String,
}

#[derive(Default)]
struct Boxes {
    open: bool,
    waiting: VecDeque<Message>,
    /// When each of the last ones was taken on.
    admitted: VecDeque<Instant>,
}

impl Boxes {
    /// False if there have been too many.
    fn add(&mut self, message: Message, now: Instant) -> bool {
        while self
            .admitted
            .front()
            .is_some_and(|t| now.duration_since(*t) >= MINUTE)
        {
            self.admitted.pop_front();
        }
        if self.admitted.len() >= BOXES {
            return false;
        }
        self.admitted.push_back(now);
        self.waiting.push_back(message);
        true
    }

    /// The next to show, if none is open. The caller shows it, and says so with
    /// `closed` when the person has closed it.
    fn next(&mut self, active_origin: Option<&str>) -> Option<Message> {
        if self.open {
            return None;
        }
        // Those of a server the person has left are dropped.
        self.waiting
            .retain(|message| may_download(&message.source, active_origin));
        let next = self.waiting.pop_front();
        self.open = next.is_some();
        next
    }

    fn closed(&mut self) {
        self.open = false;
    }
}

/// What the end of a download calls for.
#[derive(Debug, PartialEq)]
enum End {
    Saved(PathBuf),
    /// With the name of the file, if it got that far.
    Failed(Option<String>),
    /// One that was refused, or that the person knows of.
    Nothing,
}

pub struct Downloads {
    /// Or none if the system knows no folder and there is no home either.
    dir: Option<PathBuf>,
    pending: Mutex<Vec<Pending>>,
    boxes: Mutex<Boxes>,
}

impl Downloads {
    /// The person's folder for downloads. Linux only knows one if their settings
    /// name it, and the web view then uses the folder the app was started from.
    pub fn new(known: Option<PathBuf>, home: Option<PathBuf>) -> Self {
        Self {
            dir: known.or_else(|| Some(home?.join("Downloads"))),
            pending: Mutex::default(),
            boxes: Mutex::default(),
        }
    }

    /// Says where a download goes, in place of the web view's `destination`, or
    /// why it cannot go there.
    fn begin(&self, url: &Url, destination: &mut PathBuf) -> std::io::Result<()> {
        let mut pending = self.pending.lock().unwrap();
        // One that could not begin may never have been said to have ended.
        pending.retain(|p| !(p.told && p.url == *url));
        let given = destination.file_name().unwrap_or("download".as_ref());
        let name = unnumbered(
            &given.to_string_lossy(),
            destination.parent().unwrap_or(Path::new("")),
        );
        let made = match &self.dir {
            Some(dir) => {
                *destination = free(dir, &name, |file| {
                    // Two names can be one file on macOS and Windows.
                    let same = |p: &Pending| p.file.as_os_str().eq_ignore_ascii_case(file);
                    pending.iter().any(same) || file.symlink_metadata().is_ok()
                });
                std::fs::create_dir_all(dir)
            }
            None => Ok(()),
        };
        pending.push(Pending {
            url: url.clone(),
            file: destination.clone(),
            name,
            told: made.is_err(),
        });
        made
    }

    /// Takes in that a download has ended. `path` is only known on some systems,
    /// and not when it failed.
    fn end(&self, url: &Url, path: Option<&Path>, success: bool) -> End {
        let mut pending = self.pending.lock().unwrap();
        let by_path = pending.iter().position(|p| path == Some(p.file.as_path()));
        let at = by_path.or_else(|| pending.iter().position(|p| p.url == *url));
        match (at.map(|at| pending.remove(at)), success) {
            (Some(p), true) => End::Saved(p.file),
            (Some(p), false) if p.told => End::Nothing,
            (Some(p), false) => End::Failed(Some(p.name)),
            (None, true) => End::Nothing,
            (None, false) => End::Failed(None),
        }
    }
}

/// The web view asks to save a file from `url`. False if it may not.
pub fn requested(
    handle: &AppHandle,
    state: &AppState,
    url: &Url,
    destination: &mut PathBuf,
) -> bool {
    if !may_download(url, state.active_origin().as_deref()) {
        return false;
    }
    match state.downloads.begin(url, destination) {
        Ok(()) => true,
        Err(e) => {
            let name = destination.file_name().unwrap_or_default();
            let name = name.to_string_lossy().into_owned();
            failed(handle, state, url, Some(name), &format!(": {e}"));
            false
        }
    }
}

/// A download is done, or has failed.
pub fn finished(
    handle: &AppHandle,
    state: &AppState,
    url: &Url,
    path: Option<&Path>,
    success: bool,
) {
    match state.downloads.end(url, path, success) {
        End::Saved(file) if !state.is_quitting() => reveal(&file),
        End::Failed(name) => failed(handle, state, url, name, ""),
        _ => {}
    }
}

/// Notes a failed download in the log, without the file's name: a log is what
/// people send to others. Then shows it. Past [`BOXES`] it does neither.
fn failed(handle: &AppHandle, state: &AppState, url: &Url, name: Option<String>, why: &str) {
    // Stopping its server or refusing it ends a download too, and that is no news.
    if state.is_quitting() || !may_download(url, state.active_origin().as_deref()) {
        return;
    }
    let message = Message {
        source: url.clone(),
        name: name.unwrap_or_else(|| "The file".into()),
    };
    let now = Instant::now();
    let shown = {
        let mut boxes = state.downloads.boxes.lock().unwrap();
        boxes.add(message, now)
    };
    if shown {
        let dir = state.downloads.dir.clone().unwrap_or_default();
        state.log(&format!(
            "a download could not be saved to {}{why}",
            dir.display()
        ));
        show_next(handle, state);
    }
}

/// Shows the next message, if none is open, and returns at once: a download
/// ends on the thread that draws the window, and nothing may wait there for a
/// person. So the box is opened by another turn of that thread, with a call
/// that returns when the box is there, and a thread of its own waits until it is
/// closed.
fn show_next(handle: &AppHandle, state: &AppState) {
    let (app, state) = (handle.clone(), state.clone());
    thread::spawn(move || loop {
        let origin = state.active_origin();
        let next = state
            .downloads
            .boxes
            .lock()
            .unwrap()
            .next(origin.as_deref());
        let Some(message) = next.filter(|_| !state.is_quitting()) else {
            break;
        };
        let text = sentence(&message.name, state.name(), cfg!(target_os = "macos"));
        open_box(&app, text);
        state.downloads.boxes.lock().unwrap().closed();
    });
}

/// Shows the system's own message box on top of the window, and waits until it
/// is closed. Never on the main thread.
fn open_box(handle: &AppHandle, text: String) {
    let (tell, told) = std::sync::mpsc::channel();
    let app = handle.clone();
    let _ = handle.run_on_main_thread(move || {
        let Some(win) = main_window(&app) else { return };
        // Not `show` of `rfd::MessageDialog`, which waits for the person here.
        let closed = rfd::AsyncMessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(TITLE)
            .set_description(text)
            .set_parent(&win)
            .show();
        #[cfg(target_os = "macos")]
        let_quit(&win);
        let _ = tell.send(closed);
    });
    if let Ok(closed) = told.recv() {
        tauri::async_runtime::block_on(closed);
    }
}

/// A Mac app with a message on its window does not quit from the Dock or when
/// the computer is shut down, unless the message says that it may.
#[cfg(target_os = "macos")]
fn let_quit(win: &tauri::WebviewWindow) {
    if let Ok(window) = win.ns_window() {
        // The window is there: this is the main thread, and `win` was just used.
        let window: &objc2_app_kit::NSWindow = unsafe { &*window.cast() };
        if let Some(sheet) = window.attachedSheet() {
            sheet.setPreventsApplicationTerminationWhenModal(false);
        }
    }
}

fn sentence(name: &str, app: &str, mac: bool) -> String {
    let place = if mac {
        " (System Settings > Privacy & Security > Files and Folders)"
    } else {
        ""
    };
    format!(
        "{} could not be saved to your Downloads folder. Check that {app} may use that folder{place} and that the disk has room, then try again.",
        shown(name)
    )
}

/// A file's name as a message shows it: on one line, as it is typed, and
/// shortened in the middle. A character that is not drawn, or that turns the
/// text around, is shown as one that stands for it.
fn shown(name: &str) -> String {
    let turns = |c| matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let visible = |c: char| {
        if c.is_control() || turns(c) {
            '\u{fffd}'
        } else {
            c
        }
    };
    let name: Vec<char> = name.chars().map(visible).collect();
    if name.len() <= NAME_SHOWN {
        return name.into_iter().collect();
    }
    let half = NAME_SHOWN / 2;
    let (start, end) = (&name[..half], &name[name.len() - (half - 1)..]);
    start.iter().chain(&['…']).chain(end).collect()
}

/// Where the ending of a name begins: ".pdf" of "quote v1.2.pdf", and ".tar.gz"
/// is one. A dot at the start of a name begins none.
fn ending(name: &str) -> usize {
    let dot = |name: &str| name.rfind('.').filter(|at| *at > 0);
    match dot(name) {
        Some(at) if name[at..].contains(' ') => name.len(),
        Some(at) => dot(&name[..at])
            .filter(|first| name[*first..at].eq_ignore_ascii_case(".tar"))
            .unwrap_or(at),
        None => name.len(),
    }
}

/// The name a server gave, if the web view put a number in it because of a file
/// in `dir`. On macOS and Linux it puts that before the first dot, which makes
/// "quote v1 (1).2.pdf" of "quote v1.2.pdf".
fn unnumbered(name: &str, dir: &Path) -> String {
    let at = if cfg!(windows) {
        ending(name)
    } else {
        name.find('.').unwrap_or(name.len())
    };
    let (stem, end) = name.split_at(at);
    let number = stem.strip_suffix(')').and_then(|s| s.rsplit_once(" ("));
    if let Some((stem, number)) = number {
        let plain = format!("{stem}{end}");
        if number.parse::<u32>().is_ok() && dir.join(&plain).symlink_metadata().is_ok() {
            return plain;
        }
    }
    name.into()
}

/// The first of `name`, "name (1)", "name (2)" and so on in `dir` that is not
/// taken.
fn free(dir: &Path, name: &str, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let (stem, end) = name.split_at(ending(name));
    let mut file = dir.join(name);
    let mut count = 0;
    while taken(&file) {
        count += 1;
        file = dir.join(format!("{stem} ({count}){end}"));
    }
    file
}

/// Shows a downloaded file in its folder.
fn reveal(path: &Path) {
    #[cfg(target_os = "macos")]
    if let Some(open) = system_program("open") {
        spawn_and_forget(Command::new(open).arg("-R").arg(path));
    }
    #[cfg(target_os = "linux")]
    if let (Some(dir), Some(open)) = (path.parent(), system_program("xdg-open")) {
        spawn_and_forget(Command::new(open).arg(dir));
    }
    #[cfg(windows)]
    if let Some(explorer) = system_program("explorer") {
        use std::os::windows::process::CommandExt;
        // Explorer reads its command line itself, and wants the quotes around the
        // path alone. A path has none of its own.
        let mut select = std::ffi::OsString::from("/select,\"");
        select.push(path);
        select.push("\"");
        spawn_and_forget(Command::new(explorer).raw_arg(select));
    }
}

pub fn spawn_and_forget(command: &mut Command) {
    if let Ok(mut child) = command.spawn() {
        thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::TempDir;

    fn url(path: &str) -> Url {
        Url::parse("http://127.0.0.1:4000")
            .unwrap()
            .join(path)
            .unwrap()
    }

    fn message(name: &str) -> Message {
        Message {
            source: url("/a"),
            name: name.into(),
        }
    }

    #[test]
    fn downloads_go_to_the_downloads_folder_also_when_none_is_set() {
        let home = TempDir::new();
        let set = home.0.join("Loads");
        let dir = |known| Downloads::new(known, Some(home.0.clone())).dir;
        assert_eq!(dir(Some(set.clone())), Some(set));
        assert_eq!(dir(None), Some(home.0.join("Downloads")));

        let downloads = Downloads::new(None, Some(home.0.clone()));
        let mut to = PathBuf::from("/elsewhere/a list.csv");
        downloads.begin(&url("/a"), &mut to).unwrap();
        assert_eq!(to, home.0.join("Downloads").join("a list.csv"));
        assert!(to.parent().unwrap().is_dir());
    }

    #[test]
    fn a_second_file_of_a_name_gets_a_number_before_its_ending() {
        let dir = TempDir::new();
        let went = |name: &str| {
            let file = free(&dir.0, name, |file| file.exists());
            std::fs::write(&file, "").unwrap();
            file.file_name().unwrap().to_str().unwrap().to_string()
        };
        for (name, second, third) in [
            ("quote v1.2.pdf", "quote v1.2 (1).pdf", "quote v1.2 (2).pdf"),
            ("list.tar.gz", "list (1).tar.gz", "list (2).tar.gz"),
            ("list", "list (1)", "list (2)"),
            (".env", ".env (1)", ".env (2)"),
            (".env.txt", ".env (1).txt", ".env (2).txt"),
            ("v1.2 final", "v1.2 final (1)", "v1.2 final (2)"),
            ("Größe 1.5.csv", "Größe 1.5 (1).csv", "Größe 1.5 (2).csv"),
        ] {
            assert_eq!([went(name), went(name), went(name)], [name, second, third]);
        }
    }

    #[test]
    fn a_number_the_web_view_put_in_is_taken_out() {
        let dir = TempDir::new();
        let is = |name: &str| unnumbered(name, &dir.0);
        let numbered = if cfg!(windows) {
            "quote v1.2 (1).pdf"
        } else {
            "quote v1 (1).2.pdf"
        };
        // The server's own, as long as there is no file it could be for.
        assert_eq!(is(numbered), numbered);
        std::fs::write(dir.0.join("quote v1.2.pdf"), "").unwrap();
        assert_eq!(is(numbered), "quote v1.2.pdf");
        assert_eq!(is("quote v1.2.pdf"), "quote v1.2.pdf");
        std::fs::write(dir.0.join("list"), "").unwrap();
        assert_eq!(is("list (12)"), "list");
        assert_eq!(is("list (a)"), "list (a)");
    }

    #[test]
    fn two_at_once_get_two_names_and_each_ends_as_itself() {
        let home = TempDir::new();
        let downloads = Downloads::new(Some(home.0.clone()), None);
        let begin = |path: &str, name: &str| {
            let mut to = home.0.join(name);
            downloads.begin(&url(path), &mut to).unwrap();
            to
        };
        let (a, b, c) = (
            begin("/a", "x.csv"),
            begin("/a", "x.csv"),
            begin("/c", "X.csv"),
        );
        assert_eq!(a, home.0.join("x.csv"));
        assert_eq!(b, home.0.join("x (1).csv"));
        assert_eq!(c, home.0.join("X (2).csv"));

        // Only some systems say which it was. The name in a message has no number.
        assert_eq!(downloads.end(&url("/a"), Some(&b), true), End::Saved(b));
        assert_eq!(
            downloads.end(&url("/c"), None, false),
            End::Failed(Some("X.csv".into()))
        );
        assert_eq!(downloads.end(&url("/a"), None, true), End::Saved(a));
        assert_eq!(downloads.end(&url("/a"), None, true), End::Nothing);
        assert_eq!(downloads.end(&url("/a"), None, false), End::Failed(None));
    }

    #[test]
    fn a_folder_that_cannot_be_made_is_reported_once() {
        let home = TempDir::new();
        std::fs::write(home.0.join("Downloads"), "a file").unwrap();
        let downloads = Downloads::new(None, Some(home.0.clone()));
        let begin = || downloads.begin(&url("/a"), &mut PathBuf::from("/x.csv"));
        assert!(begin().is_err());
        assert_eq!(downloads.end(&url("/a"), None, false), End::Nothing);
        // The web view need not say that one ended that did not begin.
        assert!(begin().is_err());
        std::fs::remove_file(home.0.join("Downloads")).unwrap();
        assert!(begin().is_ok());
        assert_eq!(
            downloads.end(&url("/a"), None, false),
            End::Failed(Some("x.csv".into()))
        );
    }

    #[test]
    fn messages_wait_for_each_other_and_there_are_three_in_a_minute() {
        let (mut boxes, now) = (Boxes::default(), Instant::now());
        let origin = Some("http://127.0.0.1:4000");
        for name in ["a", "b", "c"] {
            assert!(boxes.add(message(name), now));
        }
        assert!(!boxes.add(message("d"), now + MINUTE / 2));
        for name in ["a", "b", "c"] {
            assert_eq!(boxes.next(origin).unwrap().name, name);
            assert!(boxes.next(origin).is_none(), "a second box beside {name}");
            boxes.closed();
        }
        assert!(boxes.next(origin).is_none());
        assert!(boxes.add(message("e"), now + MINUTE));
        assert_eq!(boxes.next(origin).unwrap().name, "e");
    }

    #[test]
    fn messages_that_wait_are_dropped_when_the_server_is_left() {
        let (mut boxes, now) = (Boxes::default(), Instant::now());
        for elsewhere in [None, Some("https://crm.example.com")] {
            boxes.add(message("a"), now);
            assert!(boxes.next(elsewhere).is_none());
            assert!(boxes.next(Some("http://127.0.0.1:4000")).is_none());
        }
    }

    #[test]
    fn the_message_names_the_file_as_it_is_typed_on_one_line() {
        assert_eq!(
            sentence("a list.csv", "Test", false),
            "a list.csv could not be saved to your Downloads folder. Check that Test may use that folder and that the disk has room, then try again."
        );
        assert!(sentence("a", "Test", true).contains(
            "that folder (System Settings > Privacy & Security > Files and Folders) and"
        ));
        assert_eq!(shown("<b>&amp; %s.csv"), "<b>&amp; %s.csv");
        assert_eq!(shown("a\nb\0\u{202e}c"), "a\u{fffd}b\u{fffd}\u{fffd}c");
        let long = format!("{}é{}.csv", "a".repeat(200), "b".repeat(200));
        let short = shown(&long);
        assert_eq!(short.chars().count(), NAME_SHOWN);
        assert!(short.starts_with("aaa") && short.contains("a…b") && short.ends_with("b.csv"));
    }
}
