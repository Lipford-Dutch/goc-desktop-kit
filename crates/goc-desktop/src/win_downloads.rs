//! How a download ends on Windows.
//!
//! wry asks WebView2 to say so, but lets go of the download at once. After a
//! lost connection WebView2 then tries again by itself, gives up, and nobody is
//! told. So the shell holds on to each try until the last has ended, and hears
//! why it failed too. Where a download goes stays with wry's own handler.
//!
//! WebView2 belongs to the thread that draws the window: it is made there, calls
//! its handlers there, and everything here runs in one of those or in
//! `with_webview`, which goes there too. Every object is counted, so one that is
//! held here cannot go away. When the window closes, WebView2 lets go of the
//! handler below. The downloads it holds go with it, and one that ends later
//! finds none and does nothing. Nothing here keeps the window.

use crate::app::AppState;
use crate::downloads::{self, Cause};
use crate::tries::Tries;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::Ordering;
use tauri::{AppHandle, WebviewWindow};
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{take_pwstr, DownloadStartingEventHandler, StateChangedEventHandler};
use windows_core::{Interface, Result, HSTRING, PWSTR};

type Operation = ICoreWebView2DownloadOperation;

/// Owned by the handler of new downloads, and by nothing else. A handler that a
/// download has must not own it, or the two would keep each other.
type Lives = RefCell<Tries<Operation>>;

/// If this cannot be done, the end is heard from wry, as far as wry knows it.
pub fn watch(window: &WebviewWindow, state: &AppState) -> tauri::Result<()> {
    let (handle, state) = (tauri::Manager::app_handle(window).clone(), state.clone());
    window.with_webview(move |view| {
        let lives = Rc::new(Lives::default());
        let for_events = state.clone();
        let starting = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            args.map_or(Ok(()), |args| started(&handle, &for_events, &lives, &args))
        }));
        // The type is named so that this does not build with another version of
        // `webview2-com` than Tauri's.
        let controller: ICoreWebView2Controller = view.controller();
        // SAFETY: Tauri runs this on the window's thread, with the controller of
        // a window that is there, and it is held until the end of this.
        let view = unsafe { controller.CoreWebView2() };
        let added = view.and_then(|view| {
            let view = view.cast::<ICoreWebView2_4>()?;
            // SAFETY: the same thread, and `view` is held here. WebView2 counts
            // itself as an owner of the handler, so that lives as long as it is
            // called. The token is written before this returns.
            unsafe { view.add_DownloadStarting(&starting, &mut 0) }
        });
        match added {
            Ok(()) => state.downloads.watched.store(true, Ordering::SeqCst),
            Err(e) => state.log(&format!("the end of a download may go unnoticed: {e}")),
        }
    })
}

/// wry's handler came first: it was there first, and has said where the file
/// goes, or that it may not come.
fn started(
    handle: &AppHandle,
    state: &AppState,
    lives: &Rc<Lives>,
    args: &ICoreWebView2DownloadStartingEventArgs,
) -> Result<()> {
    // SAFETY: WebView2 calls this on its thread, and `args` is good until it
    // returns. What comes back is an owner of its own.
    let operation = unsafe { args.DownloadOperation()? };
    // SAFETY: this thread, `operation` is held here, and `to` is `text`'s own.
    let url = text(|to| unsafe { operation.Uri(to) })?;
    // After a lost connection WebView2 tries again by itself. That is a new
    // operation, which has the reason from the start.
    let again = reason(&operation) != COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE;

    let mut cancelled = Default::default();
    // SAFETY: as for `DownloadOperation`. `cancelled` is written before the call
    // returns.
    unsafe { args.Cancel(&mut cancelled)? };
    if cancelled.as_bool() {
        if again {
            // Either the window has moved to another server, or the person was
            // told just now why it cannot go on.
            let unused = lives.borrow_mut().refused(&url);
            state.downloads.release(&unused);
        }
        return Ok(());
    }

    // SAFETY: as for `DownloadOperation`, and `to` is `text`'s own.
    let file = text(|to| unsafe { args.ResultFilePath(to) })?;
    let mut file = PathBuf::from(file);
    if again {
        let first = lives.borrow_mut().first_file(&url);
        if let Some(first) = first.filter(|first| state.downloads.goes_on(first, &file)) {
            let path = HSTRING::from(first.as_path());
            // SAFETY: as for `DownloadOperation`. WebView2 copies the path.
            unsafe { args.SetResultFilePath(&path)? };
            file = first;
        }
    }
    let held = operation.clone();
    lives.borrow_mut().begun(&url, held, &file, again);

    let (handle, state, lives) = (handle.clone(), state.clone(), Rc::downgrade(lives));
    let changed = StateChangedEventHandler::create(Box::new(move |operation, _| {
        operation.map_or(Ok(()), |o| ended(&handle, &state, &lives, &o, &url))
    }));
    // SAFETY: this thread, and `operation` is held here and in `lives`. It counts
    // itself as an owner of the handler, and lets go when it goes itself.
    unsafe { operation.add_StateChanged(&changed, &mut 0) }
}

fn ended(
    handle: &AppHandle,
    state: &AppState,
    lives: &Weak<Lives>,
    operation: &Operation,
    url: &str,
) -> Result<()> {
    let mut now = Default::default();
    // SAFETY: WebView2 calls this on its thread, and holds `operation` until it
    // returns. `now` is written before the call returns.
    unsafe { operation.State(&mut now)? };
    if now == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
        return Ok(());
    }
    // None once the window has gone.
    let ended = lives
        .upgrade()
        .and_then(|lives| lives.borrow_mut().ended(operation));
    if let (Some((file, unused)), Ok(url)) = (ended, Url::parse(url)) {
        let success = now == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED;
        let cause = cause(reason(operation));
        downloads::finished(handle, state, &url, Some(&file), success, cause);
        let unused: Vec<_> = unused.into_iter().filter(|name| *name != file).collect();
        state.downloads.release(&unused);
    }
    Ok(())
}

fn text(get: impl FnOnce(*mut PWSTR) -> Result<()>) -> Result<String> {
    let mut text = PWSTR::null();
    get(&mut text)?;
    // WebView2 gives the text away. This copies and frees it, once, and takes a
    // null for an empty one.
    Ok(take_pwstr(text))
}

fn reason(operation: &Operation) -> COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON {
    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE;
    // SAFETY: only called on WebView2's thread, by the two handlers above, and
    // the caller holds `operation`. `reason` is written before this returns.
    let _ = unsafe { operation.InterruptReason(&mut reason) };
    reason
}

fn cause(reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON) -> Cause {
    match reason {
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_ACCESS_DENIED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_BLOCKED_BY_POLICY => Cause::Folder,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_FILE_NO_SPACE => Cause::Disk,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_TIMEOUT
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_DISCONNECTED
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_SERVER_DOWN
        | COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_CONTENT_LENGTH_MISMATCH => {
            Cause::Connection
        }
        _ => Cause::Unknown,
    }
}
