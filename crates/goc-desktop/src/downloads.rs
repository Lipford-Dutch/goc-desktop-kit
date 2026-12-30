//! Where a download goes, what it is called there, and what is said when it
//! fails.

use crate::app::{main_window, AppState};
use crate::files::{random_hex, system_program};
use crate::navigation::may_download;
use crate::part::{self, FileId, Part};
use std::collections::VecDeque;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use url::Url;

const TITLE: &str = "Download failed";
/// The most message boxes in any minute, so that a page whose downloads all
/// fail cannot keep a person from the window.
const BOXES: usize = 3;
const MINUTE: Duration = Duration::from_secs(60);
/// The longest a message waits for the disk and the Trash. A Mac with many
/// backups can take half a minute to move one file there.
const PATIENCE: Duration = Duration::from_secs(2);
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
    /// The shell chose `file`, and nothing was there at that time.
    fresh: bool,
    /// What the web view made there.
    own: Option<FileId>,
    /// Another of the same address ended, and the web view did not say which of
    /// them it was. So `file` may be the other's.
    unsure: bool,
    /// It failed, and what it left is being removed.
    over: bool,
}

/// A download that failed.
#[derive(Debug, PartialEq)]
struct Failed {
    name: String,
    file: PathBuf,
    /// The file it was, if that is known.
    own: Option<FileId>,
}

/// Why a download failed. Windows says. On macOS and Linux the web view knows
/// and wry does not pass it on, so there the shell finds out what it can.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cause {
    #[cfg_attr(not(windows), allow(dead_code))]
    Connection,
    /// The app may not write to the folder.
    Folder,
    Disk,
    Unknown,
}

impl Cause {
    fn of(error: &std::io::Error) -> Self {
        match error.kind() {
            ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem => Self::Folder,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::Disk,
            _ => Self::Unknown,
        }
    }
}

/// A message that has not been shown.
struct Message {
    /// The address of the download. It is only for as long as the window shows
    /// that server.
    source: Url,
    name: String,
    cause: Cause,
    part: Part,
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
    /// With what is known of it, if it got that far.
    Failed(Option<Failed>),
    /// One that was refused, or that the person knows of.
    Nothing,
}

pub struct Downloads {
    /// Or none if the system knows no folder and there is no home either.
    dir: Option<PathBuf>,
    pending: Mutex<Vec<Pending>>,
    boxes: Mutex<Boxes>,
    /// The shell itself hears how each one ends, and wry is not listened to.
    pub watched: AtomicBool,
}

impl Downloads {
    /// The person's folder for downloads. Linux only knows one if their settings
    /// name it, and the web view then uses the folder the app was started from.
    pub fn new(known: Option<PathBuf>, home: Option<PathBuf>) -> Self {
        Self {
            dir: known.or_else(|| Some(home?.join("Downloads"))),
            pending: Mutex::default(),
            boxes: Mutex::default(),
            watched: AtomicBool::default(),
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
        let none = |e: std::io::Error| e.kind() == ErrorKind::NotFound;
        pending.push(Pending {
            url: url.clone(),
            file: destination.clone(),
            name,
            told: made.is_err(),
            fresh: self.dir.is_some() && destination.symlink_metadata().is_err_and(none),
            own: None,
            unsure: false,
            over: false,
        });
        made
    }

    /// Takes in that a download has ended. `path` is only known on some systems,
    /// and not when it failed. After one that failed, call `forget`.
    fn end(&self, url: &Url, path: Option<&Path>, success: bool) -> End {
        let mut pending = self.pending.lock().unwrap();
        let by_path = |p: &Pending| !p.over && path == Some(p.file.as_path());
        let by_url = |p: &Pending| !p.over && p.url == *url;
        let mut at = pending.iter().position(by_path);
        if at.is_none() {
            at = pending.iter().position(by_url);
            if pending.iter().filter(|p| by_url(p)).count() > 1 {
                for p in pending.iter_mut().filter(|p| by_url(p)) {
                    p.unsure = true;
                }
            }
        }
        let Some(at) = at else {
            return if success {
                End::Nothing
            } else {
                End::Failed(None)
            };
        };
        if success {
            return End::Saved(pending.remove(at).file);
        }
        if pending[at].told {
            pending.remove(at);
            return End::Nothing;
        }
        let p = &mut pending[at];
        p.over = true;
        End::Failed(Some(Failed {
            name: p.name.clone(),
            file: p.file.clone(),
            own: p.own.filter(|_| !p.unsure),
        }))
    }

    /// The web view tries again to download what goes to `first`, and was just
    /// given `now` for it. False if either is not known, and then it goes there.
    #[cfg(any(windows, test))]
    pub fn goes_on(&self, first: &Path, now: &Path) -> bool {
        let mut pending = self.pending.lock().unwrap();
        let find = |file: &Path| pending.iter().position(|p| !p.over && p.file == file);
        match (find(first), find(now)) {
            (Some(old), Some(new)) if old != new => {
                pending.remove(new);
                true
            }
            _ => false,
        }
    }

    /// Looks which file the web view makes at `file`, until it has. False if there
    /// is nothing to look for any more.
    fn look(&self, file: &Path) -> bool {
        let found = part::id_of(file);
        let mut pending = self.pending.lock().unwrap();
        let mut waits = pending.iter_mut().filter(|p| p.file == file && !p.over);
        match waits.next() {
            Some(p) if p.fresh && p.own.is_none() => {
                p.own = found;
                found.is_none()
            }
            _ => false,
        }
    }

    /// Nothing goes to these any more, and nobody has to be told.
    #[cfg(any(windows, test))]
    pub fn release(&self, files: &[PathBuf]) {
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|p| p.over || !files.contains(&p.file));
    }

    /// Another download may have this name again.
    fn forget(&self, file: &Path) {
        let mut pending = self.pending.lock().unwrap();
        pending.retain(|p| !(p.over && p.file == file));
    }
}

/// Finds out whether a file can be written to `dir`. If so, that says nothing.
fn cause_in(dir: &Path) -> Cause {
    let file = dir.join(format!(".goc-{}", random_hex(8)));
    let mut options = std::fs::OpenOptions::new();
    let written = options
        .write(true)
        .create_new(true)
        .open(&file)
        .and_then(|mut f| {
            let written = f.write_all(&[0; 64 * 1024]);
            drop(f);
            // The shell's own, just made.
            let _ = std::fs::remove_file(&file);
            written
        });
    written.map_or_else(|e| Cause::of(&e), |()| Cause::Unknown)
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
        Ok(()) => {
            // Only there is what a failed one leaves moved.
            if cfg!(target_os = "macos") {
                look_for(state.clone(), destination.clone());
            }
            #[cfg(feature = "smoke")]
            smoke::named(destination);
            true
        }
        Err(e) => {
            let name = destination.file_name().unwrap_or_default();
            let name = name.to_string_lossy().into_owned();
            let message = Message {
                source: url.clone(),
                name,
                cause: Cause::of(&e),
                part: Part::None,
            };
            failed(handle, state, message, &format!(": {e}"));
            false
        }
    }
}

/// Notes which file the web view makes, as soon as it has. It is another thread's
/// work, since the web view makes it after this returns.
fn look_for(state: AppState, file: PathBuf) {
    thread::spawn(move || {
        let begun = Instant::now();
        while state.downloads.look(&file) {
            // At first it is a matter of milliseconds. Later a person may have
            // to allow the folder first.
            let soon = begun.elapsed() < Duration::from_secs(1);
            thread::sleep(Duration::from_millis(if soon { 1 } else { 50 }));
        }
    });
}

/// For the smoke test of this repository's example only.
#[cfg(feature = "smoke")]
pub mod smoke {
    use std::path::Path;
    use std::sync::{mpsc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    type Then = Box<dyn FnOnce(&Path) + Send>;
    static THEN: Mutex<Option<Then>> = Mutex::new(None);

    /// Does something once, when the shell has chosen the name of the next
    /// download and the web view has not made the file.
    pub fn when_named(then: impl FnOnce(&Path) + Send + 'static) {
        *THEN.lock().unwrap() = Some(Box::new(then));
    }

    type Slow = (Duration, mpsc::Sender<Instant>);
    static SLOW: Mutex<Option<Slow>> = Mutex::new(None);

    /// From now on the Trash takes this much longer. Says when it was asked.
    pub fn slow_trash(longer: Duration) -> mpsc::Receiver<Instant> {
        let (tell, told) = mpsc::channel();
        *SLOW.lock().unwrap() = Some((longer, tell));
        told
    }

    pub(super) fn trash_is_asked() {
        let slow = SLOW.lock().unwrap().clone();
        if let Some((longer, tell)) = slow {
            let _ = tell.send(Instant::now());
            thread::sleep(longer);
        }
    }

    pub(super) fn named(file: &Path) {
        if let Some(then) = THEN.lock().unwrap().take() {
            then(file);
        }
    }
}

/// A download is done, or has failed because of `cause`.
pub fn finished(
    handle: &AppHandle,
    state: &AppState,
    url: &Url,
    path: Option<&Path>,
    success: bool,
    cause: Cause,
) {
    let ended = state.downloads.end(url, path, success);
    // This is the thread that draws the window, and quitting waits for it. What
    // arrived stays where it is, and nobody is told.
    if state.is_quitting() {
        return;
    }
    match ended {
        End::Saved(file) => reveal(&file),
        End::Failed(download) => {
            let (handle, state, url) = (handle.clone(), state.clone(), url.clone());
            thread::spawn(move || clean_up(&handle, &state, url, download, cause));
        }
        End::Nothing => {}
    }
}

/// Finds the cause, then clears the part away, and waits for both no longer than
/// `patience`. Without an answer by then it is `known`, and a part may be there.
/// What became of the part later comes from the channel, and only then.
fn in_time(
    patience: Duration,
    known: Cause,
    find: impl FnOnce() -> Cause + Send + 'static,
    clear: impl FnOnce() -> Part + Send + 'static,
) -> (Cause, Part, mpsc::Receiver<Part>) {
    let begun = Instant::now();
    let (tell_cause, cause) = mpsc::channel();
    let (tell_part, part) = mpsc::channel();
    thread::spawn(move || {
        // While the part is there: without it a full disk has room again.
        let _ = tell_cause.send(find());
        let _ = tell_part.send(clear());
    });
    let left = || patience.saturating_sub(begun.elapsed());
    let cause = cause.recv_timeout(left()).unwrap_or(known);
    let now = part.recv_timeout(left()).unwrap_or(Part::Left);
    (cause, now, part)
}

/// After a download that failed: sees to the part that arrived, and says so.
/// Never on the main thread. Quitting does not wait for it.
fn clean_up(
    handle: &AppHandle,
    state: &AppState,
    source: Url,
    download: Option<Failed>,
    cause: Cause,
) {
    // One that never began, such as one from another site, is not looked into.
    let look = cause == Cause::Unknown && download.is_some();
    let dir = state.downloads.dir.clone().filter(|_| look);
    let find = move || dir.map_or(cause, |dir| cause_in(&dir));
    let at = download.as_ref().map(|d| (d.file.clone(), d.own));
    let for_part = state.clone();
    let clear = move || {
        let Some((file, own)) = at else {
            return Part::None;
        };
        let part = part::clear(&file, own, |file| {
            #[cfg(feature = "smoke")]
            smoke::trash_is_asked();
            !for_part.is_quitting() && part::to_trash(file)
        });
        for_part.downloads.forget(&file);
        part
    };
    let (cause, part, later) = in_time(PATIENCE, cause, find, clear);
    let message = Message {
        source,
        name: download.map_or_else(|| "The file".into(), |d| d.name),
        cause,
        part,
    };
    let why = match cause {
        Cause::Folder => ": the app may not write there",
        Cause::Disk => ": the disk is full",
        Cause::Connection => ": the connection to the server was lost",
        Cause::Unknown => "",
    };
    let left = match part {
        Part::None => "",
        Part::Trashed => "; the part that arrived is in the Trash",
        Part::Left => "; a part of it may be there",
    };
    let said = failed(handle, state, message, &format!("{why}{left}"));
    // The box is not changed, and there is no second one.
    if said && later.recv() == Ok(Part::Trashed) {
        state.log("the part of a download that failed is in the Trash now");
    }
}

/// Notes a failed download in the log, without the file's name: a log is what
/// people send to others. Then shows it. Past [`BOXES`] it does neither, and this
/// is false.
fn failed(handle: &AppHandle, state: &AppState, message: Message, why: &str) -> bool {
    // Stopping its server or refusing it ends a download too, and that is no news.
    if state.is_quitting() || !may_download(&message.source, state.active_origin().as_deref()) {
        return false;
    }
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
    shown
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
        let text = sentence(&message, state.name(), cfg!(target_os = "macos"));
        open_box(&app, text);
        state.downloads.boxes.lock().unwrap().closed();
    });
}

/// Shows the system's own message box on top of the window, and waits until it
/// is closed. Never on the main thread.
fn open_box(handle: &AppHandle, text: String) {
    let (tell, told) = mpsc::channel();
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

fn sentence(message: &Message, app: &str, mac: bool) -> String {
    let place = if mac {
        " (System Settings > Privacy & Security > Files and Folders)"
    } else {
        ""
    };
    let folder = format!("that {app} may use that folder{place}");
    let check = match message.cause {
        Cause::Connection => "the connection to the server".into(),
        Cause::Folder => folder,
        Cause::Disk => "that the disk has room".into(),
        Cause::Unknown => {
            format!("the connection to the server, {folder}, and that the disk has room")
        }
    };
    let left = match message.part {
        Part::None => "",
        Part::Trashed => " The part that arrived is in the Trash.",
        Part::Left => " Part of the file may be in your Downloads folder.",
    };
    format!(
        "{} could not be saved to your Downloads folder. Check {check}, then try again.{left}",
        shown(&message.name)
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
            cause: Cause::Unknown,
            part: Part::None,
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
    fn a_slow_trash_does_not_hold_up_what_is_said() {
        let patience = Duration::from_millis(300);
        let slow = |time, part| {
            move || {
                thread::sleep(Duration::from_millis(time));
                part
            }
        };
        let quick = |cause| move || cause;
        let begun = Instant::now();
        let (cause, part, later) = in_time(
            patience,
            Cause::Unknown,
            quick(Cause::Disk),
            slow(1500, Part::Trashed),
        );
        assert!(begun.elapsed() < Duration::from_millis(1200));
        assert_eq!((cause, part), (Cause::Disk, Part::Left));
        assert_eq!(later.recv(), Ok(Part::Trashed));

        // A disk that does not answer has the same time, not its own.
        let begun = Instant::now();
        let stuck = move || {
            thread::sleep(Duration::from_millis(1500));
            Cause::Disk
        };
        let (cause, part, _) = in_time(patience, Cause::Unknown, stuck, || Part::None);
        assert!(begun.elapsed() < Duration::from_millis(1200));
        assert_eq!((cause, part), (Cause::Unknown, Part::Left));

        // In time it is known at once, and nothing comes later.
        let wait = Duration::from_secs(30);
        let (_, part, later) = in_time(wait, Cause::Unknown, quick(Cause::Unknown), || {
            Part::Trashed
        });
        assert_eq!(part, Part::Trashed);
        assert!(later.recv().is_err());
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
        assert_eq!(failed_name(&downloads, "/c"), "X.csv");
        assert_eq!(downloads.end(&url("/a"), None, true), End::Saved(a));
        assert_eq!(downloads.end(&url("/a"), None, true), End::Nothing);
        assert_eq!(downloads.end(&url("/a"), None, false), End::Failed(None));
    }

    fn fail(downloads: &Downloads, path: &str) -> Failed {
        match downloads.end(&url(path), None, false) {
            End::Failed(Some(failed)) => failed,
            other => panic!("{other:?}"),
        }
    }

    fn failed_name(downloads: &Downloads, path: &str) -> String {
        fail(downloads, path).name
    }

    /// Begins one of that name, and lets the web view write a part of it.
    fn part(downloads: &Downloads, path: &str, name: &str) -> PathBuf {
        let mut to = PathBuf::from("/elsewhere").join(name);
        downloads.begin(&url(path), &mut to).unwrap();
        std::fs::write(&to, "a pa").unwrap();
        to
    }

    #[cfg(unix)]
    #[test]
    fn the_file_the_web_view_made_is_known_when_it_fails() {
        let home = TempDir::new();
        let downloads = Downloads::new(Some(home.0.clone()), None);
        let mut file = PathBuf::from("/elsewhere/x.csv");
        downloads.begin(&url("/a"), &mut file).unwrap();
        assert!(downloads.look(&file), "nothing is there yet");
        std::fs::write(&file, "a pa").unwrap();
        assert!(!downloads.look(&file));
        let own = part::id_of(&file);
        // Another one that takes its place is not taken for it.
        std::fs::rename(&file, home.0.join("away")).unwrap();
        std::fs::write(&file, "another's").unwrap();
        assert!(!downloads.look(&file));
        assert_eq!(fail(&downloads, "/a").own, own);
        assert_ne!(part::id_of(&file), own);

        // Its name is not given away before that is seen to.
        std::fs::remove_file(&file).unwrap();
        assert_eq!(part(&downloads, "/b", "x.csv"), home.0.join("x (1).csv"));
        downloads.forget(&file);
        assert_eq!(part(&downloads, "/c", "x.csv"), file);
    }

    #[test]
    fn one_that_is_tried_again_keeps_its_name() {
        let home = TempDir::new();
        let downloads = Downloads::new(Some(home.0.clone()), None);
        let first = part(&downloads, "/a", "x.csv");
        let mut again = home.0.join("x.csv");
        downloads.begin(&url("/a"), &mut again).unwrap();
        assert_eq!(again, home.0.join("x (1).csv"));
        assert!(downloads.goes_on(&first, &again));
        assert!(!downloads.goes_on(&first, &again));
        assert_eq!(part(&downloads, "/b", "x.csv"), again);
        downloads.release(std::slice::from_ref(&again));
        std::fs::remove_file(&again).unwrap();
        assert_eq!(part(&downloads, "/c", "x.csv"), again);
        assert_eq!(fail(&downloads, "/a").file, first);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_known_of_two_that_cannot_be_told_apart() {
        let home = TempDir::new();
        let downloads = Downloads::new(Some(home.0.clone()), None);
        for _ in 0..2 {
            let file = part(&downloads, "/a", "x.csv");
            assert!(!downloads.look(&file));
        }
        // Nobody says which of them it was.
        let saved = downloads.end(&url("/a"), None, true);
        assert!(matches!(saved, End::Saved(_)));
        assert_eq!(fail(&downloads, "/a").own, None);

        // One that is not where the shell chose.
        let nowhere = Downloads::new(None, None);
        let mut file = home.0.join("y.csv");
        nowhere.begin(&url("/a"), &mut file).unwrap();
        std::fs::write(&file, "a pa").unwrap();
        assert!(!nowhere.look(&file));
        assert_eq!(fail(&nowhere, "/a").own, None);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_the_app_may_not_write_to_is_known_as_the_cause() {
        use std::os::unix::fs::PermissionsExt;
        let home = TempDir::new();
        let may = |mode| {
            std::fs::set_permissions(&home.0, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        assert_eq!(cause_in(&home.0), Cause::Unknown);
        assert_eq!(std::fs::read_dir(&home.0).unwrap().count(), 0);

        may(0o500);
        let cause = cause_in(&home.0);
        may(0o700);
        assert_eq!(cause, Cause::Folder);
    }

    #[test]
    fn an_error_says_which_cause_it_is() {
        for (kind, cause) in [
            (ErrorKind::PermissionDenied, Cause::Folder),
            (ErrorKind::ReadOnlyFilesystem, Cause::Folder),
            (ErrorKind::StorageFull, Cause::Disk),
            (ErrorKind::NotFound, Cause::Unknown),
        ] {
            assert_eq!(Cause::of(&kind.into()), cause);
        }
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
        assert_eq!(failed_name(&downloads, "/a"), "x.csv");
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
        let says = |cause, part, mac| {
            let message = Message {
                cause,
                part,
                ..message("a list.csv")
            };
            let said = sentence(&message, "Test", mac);
            let start = "a list.csv could not be saved to your Downloads folder. Check ";
            said.strip_prefix(start).unwrap().to_string()
        };
        assert_eq!(
            says(Cause::Unknown, Part::None, false),
            "the connection to the server, that Test may use that folder, and that the disk has room, then try again."
        );
        assert_eq!(
            says(Cause::Unknown, Part::Left, true),
            "the connection to the server, that Test may use that folder (System Settings > Privacy & Security > Files and Folders), and that the disk has room, then try again. Part of the file may be in your Downloads folder."
        );
        assert_eq!(
            says(Cause::Connection, Part::None, false),
            "the connection to the server, then try again."
        );
        assert_eq!(
            says(Cause::Folder, Part::None, false),
            "that Test may use that folder, then try again."
        );
        assert_eq!(
            says(Cause::Disk, Part::None, true),
            "that the disk has room, then try again."
        );
        assert_eq!(
            says(Cause::Disk, Part::Trashed, true),
            "that the disk has room, then try again. The part that arrived is in the Trash."
        );
        assert_eq!(shown("<b>&amp; %s.csv"), "<b>&amp; %s.csv");
        assert_eq!(shown("a\nb\0\u{202e}c"), "a\u{fffd}b\u{fffd}\u{fffd}c");
        let long = format!("{}é{}.csv", "a".repeat(200), "b".repeat(200));
        let short = shown(&long);
        assert_eq!(short.chars().count(), NAME_SHOWN);
        assert!(short.starts_with("aaa") && short.contains("a…b") && short.ends_with("b.csv"));
    }
}
