//! `confirm` and `alert` of a server's page, on macOS.
//!
//! WebKit draws neither. It asks the web view's `UIDelegate`, and if that has no
//! method for it, a page is told "no" at once and nothing is shown. The
//! delegate is wry's, which has no such methods (0.58.2) and no setting for
//! them. So the shell adds the two methods to wry's class when it has made its
//! window. All that this takes for granted about wry is in [`install`] and is
//! looked at there; where it is not so, a page is told "no" as before, and the
//! log says it. The example's smoke test presses the buttons, so it fails too.
//!
//! WebKit's page waits for the answer, not the app's window: the method returns
//! at once and the answer is given later. WebKit raises an exception if it is
//! given twice or never, which [`Answer`] sees to.

use crate::app::{main_window, AppState};
use crate::questions::{is_on_server, text, End, Patience, STOPPED};
use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSModalResponse, NSWindow};
use objc2_foundation::NSString;
use objc2_web_kit::{WKFrameInfo, WKWebView};
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tauri::{AppHandle, WebviewWindow};

/// WebKit's answer, given once: with [`Answer::give`], or as "no" when it is let
/// go of in any other way.
struct Answer(Option<Box<dyn FnOnce(bool)>>);

impl Answer {
    fn give(mut self, yes: bool) {
        if let Some(give) = self.0.take() {
            give(yes);
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(give) = self.0.take() {
            give(false);
        }
    }
}

/// What is on the window.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Confirm,
    Alert,
    /// The shell's own: the page is stopped.
    Stopped,
}

struct Open {
    serial: u64,
    kind: Kind,
    answer: Answer,
    alert: Retained<NSAlert>,
    window: Retained<NSWindow>,
}

impl Open {
    fn take_away(self) {
        self.answer.give(false);
        self.window.endSheet(&self.alert.window());
    }
}

#[derive(Default)]
struct Questions {
    open: Option<Open>,
    asked: u64,
    patience: Patience,
    left: Option<Instant>,
}

/// After the window was sent elsewhere, the old page is told "no" until the next
/// one is there: its next question would keep that from coming. If none comes,
/// because it could not be loaded or is a place in the same page, the web view is
/// not loading, and the page may ask again. It need not have begun to load at
/// once, so this long it may in no case.
const LEAVING: Duration = Duration::from_secs(1);
/// And after this long it may in any case. A server that hangs up can leave the
/// web view loading for a minute, and one that sends a little at a time for ever.
/// The person sees the question then, and answers it.
const LEAVING_ENDS: Duration = Duration::from_secs(10);

/// If the old page may still not ask, so long after the window was sent elsewhere.
fn is_leaving(since: Duration, loading: impl FnOnce() -> bool) -> bool {
    since < LEAVING || (since < LEAVING_ENDS && loading())
}

thread_local! {
    /// Only the main thread's is used: WebKit and AppKit work on no other.
    static QUESTIONS: RefCell<Questions> = RefCell::default();
}

/// The example watches the delegate on the main thread. A page can go away
/// before JavaScript can tell the test what answer it got.
#[cfg(feature = "smoke")]
pub mod watch {
    use std::cell::{Cell, RefCell};
    use std::time::Instant;

    #[derive(Default)]
    pub struct Trace {
        pub asked: usize,
        pub answers: Vec<(usize, bool)>,
        pub sheets: Vec<Instant>,
        pub arrivals: usize,
    }

    thread_local! {
        pub(super) static PAUSE: Cell<bool> = const { Cell::new(false) };
        pub(super) static TRACE: RefCell<Trace> = RefCell::default();
    }

    /// Hold the main thread after the first answer, before navigation can commit.
    pub fn pause_after_answer() {
        PAUSE.set(true);
    }

    pub fn take() -> Trace {
        TRACE.take()
    }

    /// Exercise the commit callback with a sheet still open, even on a fast Mac.
    pub fn commit() {
        super::arrived();
    }
}

/// For the methods, which WebKit calls with nothing of the shell's.
static STATE: OnceLock<AppState> = OnceLock::new();

/// wry's class is called by its Rust path, its name and wry's version.
fn is_wrys(class: &str) -> bool {
    class.starts_with("wry::") && class.contains("::WryWebViewUIDelegate")
}

/// Both methods, which differ in the block that takes the answer.
type Method<T> =
    extern "C-unwind" fn(&AnyObject, Sel, &WKWebView, &NSString, &WKFrameInfo, &DynBlock<T>);
/// How Objective-C writes the arguments of both methods: nothing is returned;
/// the delegate, the selector, three objects and a block are given.
const ARGUMENTS: &std::ffi::CStr = c"v@:@@@@?";

/// Lets the pages in `win` ask. Call it once, when the window has been made.
pub fn install(win: &WebviewWindow, state: &AppState) {
    let _ = STATE.set(state.clone());
    let log = state.clone();
    let done = win.with_webview(move |webview| {
        // SAFETY: Tauri runs this on the main thread, and what it calls `inner`
        // is its live WKWebView.
        let added = unsafe { add_methods(&*webview.inner().cast::<WKWebView>()) };
        if let Err(why) = added {
            log.log(&format!("pages cannot ask with confirm: {why}"));
        }
    });
    if let Err(e) = done {
        state.log(&format!("pages cannot ask with confirm: {e}"));
    }
}

/// # Safety
/// On the main thread only.
unsafe fn add_methods(webview: &WKWebView) -> Result<(), String> {
    let delegate = unsafe { webview.UIDelegate() }.ok_or("the web view has no delegate")?;
    let object: &AnyObject = (*delegate).as_ref();
    let class: &AnyClass = object.class();
    // Another one, such as a class macOS puts in front of it, is not the shell's
    // to change.
    if !class.name().to_str().is_ok_and(is_wrys) {
        return Err(format!("its delegate is a {:?}", class.name()));
    }
    let confirm =
        sel!(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:);
    let alert =
        sel!(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:);
    // A wry that has its own is left to it.
    if class.responds_to(confirm) || class.responds_to(alert) {
        return Err("its delegate has methods for that already".into());
    }
    let (on_confirm, on_alert) = (
        on_confirm as Method<dyn Fn(Bool)>,
        on_alert as Method<dyn Fn()>,
    );
    // SAFETY: an Imp stands for a method of any arguments. These two have those
    // that `ARGUMENTS` says, and that WKUIDelegate documents for their selectors.
    let (on_confirm, on_alert) = unsafe {
        (
            std::mem::transmute::<Method<dyn Fn(Bool)>, Imp>(on_confirm),
            std::mem::transmute::<Method<dyn Fn()>, Imp>(on_alert),
        )
    };
    let class = std::ptr::from_ref(class).cast_mut();
    for (name, method) in [(confirm, on_confirm), (alert, on_alert)] {
        // SAFETY: the class is alive, as its object is, and a class may be given
        // methods at any time.
        let added = unsafe { objc2::ffi::class_addMethod(class, name, method, ARGUMENTS.as_ptr()) };
        if !added.as_bool() {
            return Err(format!("its delegate did not take {name}"));
        }
    }
    // WebKit notes what a delegate can do when it is set.
    unsafe {
        webview.setUIDelegate(None);
        webview.setUIDelegate(Some(&delegate));
    }
    Ok(())
}

extern "C-unwind" fn on_confirm(
    _: &AnyObject,
    _: Sel,
    webview: &WKWebView,
    message: &NSString,
    frame: &WKFrameInfo,
    answer: &DynBlock<dyn Fn(Bool)>,
) {
    #[cfg(feature = "smoke")]
    let number = watch::TRACE.with_borrow_mut(|t| {
        t.asked += 1;
        t.asked
    });
    let answer = answer.copy();
    let answer = Answer(Some(Box::new(move |yes| {
        #[cfg(feature = "smoke")]
        watch::TRACE.with_borrow_mut(|t| t.answers.push((number, yes)));
        answer.call((yes.into(),))
    })));
    ask(webview, message, frame, Kind::Confirm, answer);
}

extern "C-unwind" fn on_alert(
    _: &AnyObject,
    _: Sel,
    webview: &WKWebView,
    message: &NSString,
    frame: &WKFrameInfo,
    answer: &DynBlock<dyn Fn()>,
) {
    let answer = answer.copy();
    let answer = Answer(Some(Box::new(move |_| answer.call(()))));
    ask(webview, message, frame, Kind::Alert, answer);
}

/// Shows the question if it may be, and answers "no" if not.
fn ask(webview: &WKWebView, message: &NSString, frame: &WKFrameInfo, kind: Kind, answer: Answer) {
    // A panic must not go on into WebKit. `answer` is let go of then.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let Some((title, server)) = STATE.get().and_then(|state| who(state, frame)) else {
            return;
        };
        // A message of the shell's own is on the window: nobody clicked in the page.
        let Some(window) = webview.window().filter(|w| w.attachedSheet().is_none()) else {
            return;
        };
        let may = QUESTIONS.with_borrow_mut(|q| {
            let now = Instant::now();
            // SAFETY: WebKit's own object, on the main thread.
            let loading = || unsafe { webview.isLoading() };
            let leaving = q.left.is_some_and(|at| is_leaving(now - at, loading));
            if !leaving {
                q.left = None;
            }
            q.open.is_none() && !leaving && q.patience.may_ask(&server, now)
        });
        if may {
            show(&window, &title, &text(&message.to_string()), kind, answer);
        }
    }));
}

/// Puts it on the window and returns at once.
fn show(window: &Retained<NSWindow>, title: &str, text: &str, kind: Kind, answer: Answer) {
    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    #[cfg(feature = "smoke")]
    watch::TRACE.with_borrow_mut(|t| t.sheets.push(Instant::now()));
    let alert = NSAlert::new(main);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));
    let buttons: &[&str] = match kind {
        Kind::Confirm => &["OK", "Cancel"],
        Kind::Alert | Kind::Stopped => &["OK"],
    };
    for button in buttons {
        alert.addButtonWithTitle(&NSString::from_str(button));
    }
    // Without this the Dock and a shutdown cannot quit the app meanwhile.
    alert
        .window()
        .setPreventsApplicationTerminationWhenModal(false);
    let serial = QUESTIONS.with_borrow_mut(|q| {
        q.asked += 1;
        q.open = Some(Open {
            serial: q.asked,
            kind,
            answer,
            alert: alert.clone(),
            window: window.clone(),
        });
        q.asked
    });
    // Called when a button was pressed.
    let pressed = RcBlock::new(move |button: NSModalResponse| {
        closed(serial, button == NSAlertFirstButtonReturn);
    });
    alert.beginSheetModalForWindow_completionHandler(window, Some(&pressed));
}

/// Who asks, for the person and as an address, if it is the page of the server
/// in use and not a frame in it.
fn who(state: &AppState, frame: &WKFrameInfo) -> Option<(String, String)> {
    let active = state.active_origin().filter(|_| !state.is_quitting())?;
    // SAFETY: WebKit's own objects, on the main thread.
    let (is_main, origin) = unsafe { (frame.isMainFrame(), frame.securityOrigin()) };
    let (scheme, host, port) = unsafe { (origin.protocol(), origin.host(), origin.port()) };
    if !is_main || !is_on_server(&scheme.to_string(), &host.to_string(), port, Some(&active)) {
        return None;
    }
    let title = if state.shows_local() {
        state.name().into()
    } else {
        active.clone()
    };
    Some((title, active))
}

/// A button was pressed, or the question was taken away.
fn closed(serial: u64, ok: bool) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        // One that was taken away has had its answer.
        let open = QUESTIONS.with_borrow_mut(|q| q.open.take_if(|open| open.serial == serial));
        let Some(open) = open else { return };
        let end = match open.kind {
            Kind::Confirm if ok => End::Yes,
            Kind::Confirm => End::No,
            Kind::Alert => End::Read,
            Kind::Stopped => {
                return QUESTIONS.with_borrow_mut(|q| q.patience.was_said(Instant::now()));
            }
        };
        if QUESTIONS.with_borrow_mut(|q| q.patience.ended(end, Instant::now())) {
            if let Some(state) = STATE.get() {
                state.log("a page went on asking, so it is told no for a while");
                show(
                    &open.window,
                    state.name(),
                    STOPPED,
                    Kind::Stopped,
                    Answer(None),
                );
            }
        }
        // Not while QUESTIONS is held: the page goes on, and may ask again.
        open.answer.give(end == End::Yes);
    }));
}

/// Answers "no" to what is on the window and takes it away, before the window
/// leaves the page or the app quits. From any thread.
pub fn leave(handle: &AppHandle) {
    let leave = || {
        let open = QUESTIONS.with_borrow_mut(|q| {
            q.left = Some(Instant::now());
            let open = q.open.take();
            if open.as_ref().is_some_and(|open| open.kind == Kind::Stopped) {
                q.patience.forget();
            }
            open
        });
        if let Some(open) = open {
            open.take_away();
            #[cfg(feature = "smoke")]
            if watch::PAUSE.replace(false) {
                std::thread::sleep(Duration::from_secs(11));
            }
        }
    };
    if MainThreadMarker::new().is_some() {
        leave();
    } else if main_window(handle).is_some() {
        let _ = handle.run_on_main_thread(leave);
    }
}

/// The window has another page now, which may ask. A question that is still open
/// can only be the old page's. On the main thread.
pub fn arrived() {
    #[cfg(feature = "smoke")]
    watch::TRACE.with_borrow_mut(|t| t.arrivals += 1);
    let open = QUESTIONS.with_borrow_mut(|q| {
        q.left = None;
        // What the shell says itself is not the page's to take away.
        q.open.take_if(|open| open.kind != Kind::Stopped)
    });
    if let Some(open) = open {
        open.take_away();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_old_page_waits_for_the_next_one_but_not_for_ever() {
        for (millis, loading, leaving) in [
            (0, false, true),
            (999, false, true),
            (1_000, false, false),
            (1_000, true, true),
            (9_999, true, true),
            (10_000, true, false),
        ] {
            let since = Duration::from_millis(millis);
            assert_eq!(is_leaving(since, || loading), leaving, "{millis} {loading}");
        }
    }
}
