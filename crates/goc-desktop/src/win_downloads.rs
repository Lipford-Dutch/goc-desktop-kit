//! How a download ends on Windows.
//!
//! wry asks WebView2 to say so, but lets go of the download at once. After a
//! lost connection WebView2 then tries again by itself, gives up, and nobody is
//! told. So the shell holds on to each download until it has ended, and hears
//! why it failed too. Where a download goes stays with wry's own handler.

use crate::app::AppState;
use crate::downloads::{self, Cause};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use tauri::{AppHandle, WebviewWindow};
use url::Url;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{take_pwstr, DownloadStartingEventHandler, StateChangedEventHandler};
use windows_core::{Interface, Result, HSTRING, PWSTR};

type Operation = ICoreWebView2DownloadOperation;

/// One that has not ended, with where it goes.
struct Live {
    operation: Operation,
    url: String,
    file: PathBuf,
}

/// All of this runs on the thread that draws the window, as WebView2 does.
type Lives = Rc<RefCell<Vec<Live>>>;

/// If this cannot be done, the end is heard from wry, as far as wry knows it.
pub fn watch(window: &WebviewWindow, state: &AppState) -> tauri::Result<()> {
    let (handle, state) = (tauri::Manager::app_handle(window).clone(), state.clone());
    window.with_webview(move |view| {
        let lives = Lives::default();
        let for_events = state.clone();
        let starting = DownloadStartingEventHandler::create(Box::new(move |_, args| {
            args.map_or(Ok(()), |args| started(&handle, &for_events, &lives, &args))
        }));
        // The controller is that of a window that is there, and WebView2 keeps
        // the handler for as long as it needs it.
        let added = unsafe {
            let view = view.controller().CoreWebView2();
            view.and_then(|view| view.cast::<ICoreWebView2_4>())
                .and_then(|view| view.add_DownloadStarting(&starting, &mut 0))
        };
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
    lives: &Lives,
    args: &ICoreWebView2DownloadStartingEventArgs,
) -> Result<()> {
    let mut cancelled = Default::default();
    unsafe { args.Cancel(&mut cancelled)? };
    if cancelled.as_bool() {
        return Ok(());
    }
    let operation = unsafe { args.DownloadOperation()? };
    let url = text(|to| unsafe { operation.Uri(to) })?;
    let mut file = PathBuf::from(text(|to| unsafe { args.ResultFilePath(to) })?);

    // WebView2 tries again: this is a new operation for the same file. The old
    // one never ends, but shows why it was interrupted.
    if reason(&operation) != COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE {
        let mut lives = lives.borrow_mut();
        let mut old = (0..lives.len()).filter(|at| {
            lives[*at].url == url
                && reason(&lives[*at].operation) != COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE
        });
        // With two of one address it may be either, so it gets a name of its own.
        if let (Some(at), None) = (old.next(), old.next()) {
            drop(old);
            let first = lives.remove(at).file;
            if state.downloads.goes_on(&first, &file) {
                unsafe { args.SetResultFilePath(&HSTRING::from(first.as_path()))? };
                file = first;
            }
        }
    }

    lives.borrow_mut().push(Live {
        operation: operation.clone(),
        url: url.clone(),
        file,
    });
    let (handle, state, lives) = (handle.clone(), state.clone(), Rc::clone(lives));
    let changed = StateChangedEventHandler::create(Box::new(move |operation, _| {
        operation.map_or(Ok(()), |o| ended(&handle, &state, &lives, &o, &url))
    }));
    unsafe { operation.add_StateChanged(&changed, &mut 0) }
}

fn ended(
    handle: &AppHandle,
    state: &AppState,
    lives: &Lives,
    operation: &Operation,
    url: &str,
) -> Result<()> {
    let mut now = Default::default();
    unsafe { operation.State(&mut now)? };
    if now == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS {
        return Ok(());
    }
    let live = {
        let mut lives = lives.borrow_mut();
        let at = lives.iter().position(|live| live.operation == *operation);
        at.map(|at| lives.remove(at))
    };
    if let (Some(live), Ok(url)) = (live, Url::parse(url)) {
        let success = now == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED;
        let cause = cause(reason(operation));
        downloads::finished(handle, state, &url, Some(&live.file), success, cause);
    }
    Ok(())
}

fn text(get: impl FnOnce(*mut PWSTR) -> Result<()>) -> Result<String> {
    let mut text = PWSTR::null();
    get(&mut text)?;
    // WebView2 gives the text away, and this frees it.
    Ok(take_pwstr(text))
}

fn reason(operation: &Operation) -> COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON {
    let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NONE;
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
