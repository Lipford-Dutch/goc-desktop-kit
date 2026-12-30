//! The window, the menu, and moving between servers.

use crate::files::system_program;
use crate::launcher::Launcher;
use crate::lock::Lock;
use crate::navigation::{may_download, navigation, new_window, Goes, OutsideLinks, OutsideOpens};
use crate::origin::{canonical_http_origin, is_bundled_ui_url, launcher_url, HttpPolicy};
use crate::resources::Resources;
use crate::server::{
    http_status, local_origin, restart_warning, Control, Lifecycle, LocalServer, PortFile,
    Preparation, ServerProcess, StartContext,
};
use crate::store::{RemoteRecord, SavedServers, ServerMode, ServerProfile, Store, FILE_NAME};
use crate::Shell;
use serde::Serialize;
use std::cell::Cell;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::webview::{DownloadEvent, NewWindowResponse};
use tauri::{AppHandle, Manager, RunEvent, State, WebviewWindow, WebviewWindowBuilder, Wry};
use url::Url;

const MAIN: &str = "main";
const MENU_SWITCH: &str = "goc_switch_server";
const MENU_RELOAD: &str = "goc_reload";
const MENU_QUIT: &str = "goc_quit";
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// On top of a stop's own timeout: to ask, and to kill if that did not help.
const STOP_GRACE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    /// Nothing is being opened: the launcher shows the list.
    Idle,
    Connecting,
    Connected,
    Failed,
}

/// What can change while the app runs.
struct Runtime {
    servers: SavedServers,
    phase: Phase,
    /// What is happening, or what went wrong.
    message: String,
    /// The one server the window may show.
    active_origin: Option<String>,
    /// The bundled server, from the moment it is started.
    local: Option<Arc<ServerProcess>>,
    /// Its port, once it has answered.
    local_port: Option<u16>,
    /// Goes up with every switch; work for an earlier one gives up.
    generation: u64,
    /// The window was sent to a server, not to the launcher.
    showing_server: bool,
    /// The page the window was on when the local server stopped by itself.
    resume: Option<Url>,
    /// How many times the launcher was told how things are.
    told: Cell<u64>,
}

/// What the app is, fixed from the start.
struct Fixed {
    name: &'static str,
    http: HttpPolicy,
    links: OutsideLinks,
    port_file: PortFile,
    server: Box<dyn LocalServer>,
    /// Or why they cannot be found: only the local workspace needs them.
    resources: Result<Resources, String>,
    /// Where Tauri serves the launcher on this system.
    launcher: Url,
}

#[derive(Clone)]
struct AppState {
    fixed: Arc<Fixed>,
    life: Arc<Lifecycle>,
    runtime: Arc<Mutex<Runtime>>,
    outside: Arc<Mutex<OutsideOpens>>,
    focused: Arc<AtomicBool>,
    quitting: Arc<AtomicBool>,
    /// The app was opened again while it was quitting.
    reopen: Arc<AtomicBool>,
}

/// What the launcher page draws itself from.
#[derive(Serialize)]
struct Snapshot {
    /// Counts up. The reply to a command can reach the page after news that was
    /// sent later, and is then out of date.
    serial: u64,
    phase: Phase,
    message: String,
    profiles: Vec<ServerProfile>,
    rejected_profiles: Vec<RemoteRecord>,
    choice_pending: bool,
    active_profile: ServerProfile,
    can_return: bool,
    local_running: bool,
    notice: Option<String>,
    /// Whether to ask before saving an http address of a private network.
    private_http: bool,
}

impl Runtime {
    fn new(servers: SavedServers) -> Self {
        Self {
            servers,
            phase: Phase::Idle,
            message: String::new(),
            active_origin: None,
            local: None,
            local_port: None,
            generation: 0,
            showing_server: false,
            resume: None,
            told: Cell::new(0),
        }
    }

    /// Gives up on what is being opened. A server that has not answered yet is
    /// stopped; one that is ready keeps running.
    fn cancel_pending(&mut self, life: &Arc<Lifecycle>) {
        self.generation = self.generation.wrapping_add(1);
        if self.local_port.is_none() {
            self.stop_local(life);
        }
        if self.phase == Phase::Connecting {
            self.phase = Phase::Idle;
        }
    }

    /// Takes in what opening a server came to. Returns where the window goes,
    /// or none for the launcher, which then says what went wrong.
    fn settle(
        &mut self,
        state: &AppState,
        result: Result<(String, String), String>,
    ) -> Option<Url> {
        let ended = self.local.as_ref().is_some_and(|s| s.ended().is_some());
        match result {
            Ok((origin, path)) if !ended => {
                self.phase = Phase::Connected;
                self.message = String::new();
                self.active_origin = Some(origin.clone());
                let resume = self
                    .resume
                    .take()
                    .filter(|url| canonical_http_origin(url).as_deref() == Some(&origin));
                resume.or_else(|| Url::parse(&format!("{origin}{path}")).ok())
            }
            other => {
                self.stop_local(&state.life);
                self.phase = Phase::Failed;
                self.message = other
                    .err()
                    .unwrap_or_else(|| stopped_message(state.fixed.name));
                None
            }
        }
    }

    fn stop_local(&mut self, life: &Arc<Lifecycle>) {
        self.local_port = None;
        if let Some(server) = self.local.take() {
            life.stop_in_background(server);
        }
    }

    fn snapshot(&self, http: HttpPolicy) -> Snapshot {
        let store = self.servers.get();
        self.told.set(self.told.get() + 1);
        Snapshot {
            serial: self.told.get(),
            phase: self.phase,
            message: self.message.clone(),
            profiles: store.profiles(),
            rejected_profiles: store.rejected_profiles.clone(),
            choice_pending: store.choice_pending,
            active_profile: store.active(),
            can_return: self.active_origin.is_some(),
            local_running: self.local_port.is_some(),
            notice: self.servers.notice.clone(),
            private_http: http == HttpPolicy::PrivateNetworks,
        }
    }
}

impl AppState {
    fn runtime(&self) -> MutexGuard<'_, Runtime> {
        self.runtime.lock().expect("runtime mutex poisoned")
    }

    fn snapshot(&self) -> Snapshot {
        self.runtime().snapshot(self.fixed.http)
    }

    fn active_origin(&self) -> Option<String> {
        self.runtime().active_origin.clone()
    }

    fn choose_ports(&self) -> Result<(u16, Control), String> {
        let port = self
            .fixed
            .port_file
            .choose(&self.life.config_dir, &self.life.data_dir)?;
        Ok((port, Control::new(port)?))
    }

    fn start_context<'a>(
        &'a self,
        port: u16,
        control: &'a Control,
    ) -> Result<StartContext<'a>, String> {
        Ok(StartContext {
            resources: self.fixed.resources.as_ref().map_err(Clone::clone)?,
            data_dir: &self.life.data_dir,
            port,
            control,
        })
    }

    /// The runtime, if `generation` is still the current switch.
    fn current(&self, generation: u64) -> Result<MutexGuard<'_, Runtime>, String> {
        let rt = self.runtime();
        if rt.generation == generation {
            Ok(rt)
        } else {
            Err("Cancelled.".into())
        }
    }
}

// ---------------------------------------------------------------------------
// The window
// ---------------------------------------------------------------------------

fn main_window(handle: &AppHandle) -> Option<WebviewWindow> {
    handle.get_webview_window(MAIN)
}

fn focus_window(handle: &AppHandle) {
    if let Some(win) = main_window(handle) {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn update_title(handle: &AppHandle, state: &AppState, profile: &ServerProfile) {
    if let Some(win) = main_window(handle) {
        let name = state.fixed.name;
        let _ = win.set_title(&match profile.mode {
            ServerMode::Local => name.to_string(),
            ServerMode::Remote => format!("{name} — {}", profile.name),
        });
    }
}

fn show_server(handle: &AppHandle, state: &AppState, url: &Url) {
    state.runtime().showing_server = true;
    if let Some(win) = main_window(handle) {
        let _ = win.navigate(url.clone());
    }
}

/// Shows the launcher as things are now. It reads the state when it loads, and
/// is told of a change when it is already there.
fn show_launcher(handle: &AppHandle, state: &AppState) {
    let Some(win) = main_window(handle) else {
        return;
    };
    let (there, snapshot) = {
        let mut rt = state.runtime();
        let there = !std::mem::take(&mut rt.showing_server);
        (there, rt.snapshot(state.fixed.http))
    };
    if there && win.url().is_ok_and(|u| is_bundled_ui_url(&u)) {
        if let Ok(json) = serde_json::to_string(&snapshot) {
            let _ = win.eval(format!(
                "window.__desktopState && window.__desktopState({json});"
            ));
        }
    } else {
        let _ = win.navigate(state.fixed.launcher.clone());
    }
}

/// Opens an address in the default browser. It is one argument to the opener,
/// never part of a shell command.
fn open_in_browser(url: &Url) {
    #[cfg(target_os = "macos")]
    let command = system_program("open").map(Command::new);
    #[cfg(target_os = "linux")]
    let command = system_program("xdg-open").map(Command::new);
    #[cfg(windows)]
    let command = system_program("rundll32").map(|program| {
        let mut command = Command::new(program);
        command.arg("url.dll,FileProtocolHandler");
        command
    });
    if let Some(mut command) = command {
        spawn_and_forget(command.arg(url.as_str()));
    }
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
        let mut select = std::ffi::OsString::from("/select,");
        select.push(path.as_os_str());
        spawn_and_forget(Command::new(explorer).arg(select));
    }
}

fn spawn_and_forget(command: &mut Command) {
    if let Ok(mut child) = command.spawn() {
        thread::spawn(move || child.wait());
    }
}

/// Opens an outside address a page asked for, within [`OutsideOpens`].
fn open_outside(state: &AppState, url: &Url) {
    let server = state.active_origin().unwrap_or_default();
    let now = Instant::now();
    let mut opens = state.outside.lock().unwrap();
    match opens.admit(&server, state.focused.load(Ordering::SeqCst), now) {
        Ok(()) => open_in_browser(url),
        Err(why) => {
            if opens.note_refusal(&server, now) {
                state.life.log.line(&format!(
                    "did not open {} in the browser: {why}. Others refused in the next minute are not written here",
                    canonical_http_origin(url).unwrap_or_default()
                ));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Moving between servers
// ---------------------------------------------------------------------------

/// Opens `target`: the bundled server, started if it has to be, or a remote
/// one that answers. The window shows the launcher until then.
fn activate(handle: &AppHandle, state: &AppState, target: ServerProfile) {
    update_title(handle, state, &target);
    let (generation, running_port) = {
        let mut rt = state.runtime();
        rt.cancel_pending(&state.life);
        if target.mode == ServerMode::Remote {
            rt.stop_local(&state.life);
        }
        rt.active_origin = None;
        rt.phase = Phase::Connecting;
        rt.message = match &target.url {
            Some(url) => format!("Connecting to {url}…"),
            None => starting_message(state.fixed.name),
        };
        (rt.generation, rt.local_port)
    };
    show_launcher(handle, state);

    let (handle, state) = (handle.clone(), state.clone());
    thread::spawn(move || {
        // Slow work, so without the lock: the navigation rule needs it too.
        let result = match &target.url {
            Some(origin) => probe_remote(origin)
                .map(|()| (origin.clone(), "/".to_string()))
                .map_err(|why| {
                    format!(
                        "Could not reach {}. {why} Check your connection and retry, or switch servers.",
                        target.name
                    )
                }),
            None => match running_port.filter(|port| is_ready(&state, *port)) {
                Some(port) => Ok((local_origin(port), "/".to_string())),
                None => {
                    let show = || {
                        let (app, state) = (handle.clone(), state.clone());
                        let _ = handle.run_on_main_thread(move || {
                            if state.current(generation).is_ok() {
                                show_launcher(&app, &state);
                            }
                        });
                    };
                    let (app, watched) = (handle.clone(), state.clone());
                    start_local(&state, generation, show, move |server, how| {
                        let (to, server) = (app.clone(), Arc::clone(server));
                        let _ = app
                            .run_on_main_thread(move || local_ended(&to, &watched, &server, &how));
                    })
                }
            },
        };
        let app = handle.clone();
        // On the main thread, so it cannot cross with the menu or a command.
        let _ = handle.run_on_main_thread(move || finish(&app, &state, generation, result));
    });
}

fn finish(
    handle: &AppHandle,
    state: &AppState,
    generation: u64,
    result: Result<(String, String), String>,
) {
    let opened = {
        let Ok(mut rt) = state.current(generation) else {
            return;
        };
        rt.settle(state, result)
    };
    match opened {
        Some(url) => show_server(handle, state, &url),
        None => show_launcher(handle, state),
    }
}

fn stopped_message(name: &str) -> String {
    format!("{name}'s local server stopped. Start it again?")
}

fn starting_message(name: &str) -> String {
    format!("Starting {name}…")
}

fn is_ready(state: &AppState, port: u16) -> bool {
    let server = &state.fixed.server;
    http_status(port, server.health_path()).is_some_and(|status| server.is_healthy(status))
}

/// Does what the app wants done before its server and waits until it is. The
/// step is held as the server is, so a switch or a quit stops it. `show` runs
/// when there is something new to say.
fn run_preparation(
    state: &AppState,
    generation: u64,
    step: Preparation,
    port: u16,
    control: Control,
    lock: Lock,
    show: impl Fn(),
) -> Result<(), String> {
    let name = state.fixed.name;
    let see_log = format!("See {}.", state.life.log.path().display());
    let timeout = step.timeout;
    let to_stop = state.fixed.server.stop_method().timeout();
    let process = {
        let mut rt = state.current(generation)?;
        let process = state
            .life
            .start_preparation(step, to_stop, control, port, lock)?;
        rt.local = Some(Arc::clone(&process));
        rt.message = format!("Getting {name} ready…");
        process
    };
    process.watch(|_, _| {});
    show();
    state.life.record(&process);

    let deadline = Instant::now() + timeout;
    let how = loop {
        drop(state.current(generation)?);
        if let Some(how) = process.ended() {
            break how;
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "Getting {name} ready took longer than {}, so it was stopped. {see_log}",
                spoken(timeout)
            ));
        }
        thread::sleep(Duration::from_millis(100));
    };
    if !process.ended_well() {
        return Err(format!("Could not get {name} ready ({how}). {see_log}"));
    }
    // It has ended; this waits for what it started.
    process.stop();
    state.current(generation)?.message = starting_message(name);
    show();
    Ok(())
}

fn spoken(time: Duration) -> String {
    match time.as_secs() {
        secs if secs >= 120 && secs % 60 == 0 => format!("{} minutes", secs / 60),
        secs => format!("{secs} seconds"),
    }
}

/// Starts the bundled server and waits until it answers. Returns its origin
/// and the path to open first. `on_end` runs when the server ends.
fn start_local(
    state: &AppState,
    generation: u64,
    show: impl Fn(),
    on_end: impl FnOnce(&Arc<ServerProcess>, String) + Send + 'static,
) -> Result<(String, String), String> {
    let name = state.fixed.name;
    let method = state.fixed.server.stop_method();
    let see_log = format!("See {}.", state.life.log.path().display());

    // Never beside a server that is still stopping, one a crash left, or that
    // of another copy of the app.
    state.current(generation)?.stop_local(&state.life);
    if !state.life.wait_idle(method.timeout() + STOP_GRACE) {
        return Err("The previous local server is still stopping. Try again.".into());
    }
    state.life.prepare_folders()?;
    state.life.claim()?;
    let mut lock = state.life.stop_leftover(method)?;
    let (mut port, mut control) = state.choose_ports()?;
    let step = state
        .fixed
        .server
        .prepare(&state.start_context(port, &control)?)?;
    if let Some(step) = step {
        run_preparation(state, generation, step, port, control, lock, show)?;
        // Free only if nothing the step started still uses the data.
        lock = state.life.stop_leftover(method)?;
        // It can have taken minutes, and another program the port.
        (port, control) = state.choose_ports()?;
    }
    let launch = state
        .fixed
        .server
        .launch(&state.start_context(port, &control)?)?;

    if let Some(warning) = restart_warning(&launch.command) {
        state.life.log.line(warning);
    }
    let open_path = launch.open_path.clone();

    let server = {
        // Under the lock, so a switch always finds a started server to stop.
        let mut rt = state.current(generation)?;
        let server = state.life.start(launch, method, control, port, lock)?;
        rt.local = Some(Arc::clone(&server));
        server
    };
    server.watch(on_end);
    state.life.record(&server);

    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        drop(state.current(generation)?);
        if let Some(how) = server.ended() {
            return Err(format!("{name} stopped while starting ({how}). {see_log}"));
        }
        if is_ready(state, port) {
            state.current(generation)?.local_port = Some(port);
            return Ok((local_origin(port), open_path));
        }
        thread::sleep(Duration::from_millis(150));
    }
    Err(format!(
        "{name} did not start within {} seconds. {see_log}",
        START_TIMEOUT.as_secs()
    ))
}

/// Runs on the main thread when a bundled server ends. Only one the window was
/// using, and nobody asked to stop, is news: a stop the app asks for takes it
/// out of the runtime first, and a start reports its own.
fn local_ended(handle: &AppHandle, state: &AppState, server: &Arc<ServerProcess>, how: &str) {
    {
        let mut rt = state.runtime();
        let current = rt.local.as_ref().is_some_and(|s| Arc::ptr_eq(s, server));
        if !current || rt.phase != Phase::Connected || state.quitting.load(Ordering::SeqCst) {
            return;
        }
        state
            .life
            .log
            .line(&format!("the local server stopped by itself ({how})"));
        rt.resume = main_window(handle)
            .and_then(|win| win.url().ok())
            .filter(|url| !is_bundled_ui_url(url));
        // What it started may still run; the next start waits for that.
        rt.stop_local(&state.life);
        rt.active_origin = None;
        rt.generation = rt.generation.wrapping_add(1);
        rt.phase = Phase::Failed;
        rt.message = stopped_message(state.fixed.name);
    }
    show_launcher(handle, state);
}

/// Checks that a remote server answers before the window goes there, so one
/// that does not shows the launcher's own error, not a blank browser page.
fn probe_remote(origin: &str) -> Result<(), String> {
    let url = Url::parse(origin).map_err(|e| format!("The address is not valid: {e}."))?;
    let host = url.host_str().ok_or("The address has no hostname.")?;
    // Not from `host`: an IPv6 address is in brackets there, and would be
    // looked up as a name.
    let addresses = url
        .socket_addrs(|| None)
        .map_err(|e| format!("Could not look up {host}: {e}."))?;
    let mut last = format!("No network address was found for {host}.");
    let mut connected = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, Duration::from_secs(5)) {
            Ok(stream) => {
                connected = Some(stream);
                break;
            }
            Err(e) => last = format!("{e}."),
        }
    }
    let mut stream = connected.ok_or(last)?;

    // Over http, make sure a web server answers. Over https the window does
    // the handshake; a connection is enough to tell offline from online.
    if url.scheme() == "http" {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let authority = &origin["http://".len()..];
        let request = format!("GET / HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n");
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("The request failed: {e}."))?;
        let mut head = Vec::new();
        stream
            .take(5)
            .read_to_end(&mut head)
            .map_err(|e| format!("It did not answer in time: {e}."))?;
        if head != b"HTTP/" {
            return Err("It did not answer as a web server.".into());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Commands for the launcher page
// ---------------------------------------------------------------------------

#[tauri::command]
fn get_state(state: State<'_, AppState>) -> Snapshot {
    state.runtime().showing_server = false;
    state.snapshot()
}

#[tauri::command]
fn connect(handle: AppHandle, state: State<'_, AppState>, id: String) -> Result<Snapshot, String> {
    let target = state.runtime().servers.edit(|s, _| s.select(&id))?;
    activate(&handle, &state, target);
    Ok(state.snapshot())
}

#[tauri::command]
fn retry(handle: AppHandle, state: State<'_, AppState>) -> Snapshot {
    // None while the person has still to choose a server.
    let target = state.runtime().servers.get().startup();
    if let Some(target) = target {
        activate(&handle, &state, target);
    }
    state.snapshot()
}

#[tauri::command]
fn add_server(
    handle: AppHandle,
    state: State<'_, AppState>,
    name: String,
    url: String,
    connect: bool,
) -> Result<Snapshot, String> {
    let target = state.runtime().servers.edit(|s: &mut Store, policy| {
        let id = s.add(&name, &url, policy)?;
        connect.then(|| s.select(&id)).transpose()
    })?;
    if let Some(target) = target {
        activate(&handle, &state, target);
    }
    Ok(state.snapshot())
}

#[tauri::command]
fn update_server(
    handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
    url: String,
) -> Result<Snapshot, String> {
    let active = {
        let mut rt = state.runtime();
        let moved = rt
            .servers
            .edit(|s, policy| s.update(&id, &name, &url, policy))?;
        let active = rt.servers.get().active();
        if moved && active.id == id {
            // The old address is no longer trusted; connecting checks the new.
            rt.cancel_pending(&state.life);
            rt.active_origin = None;
            rt.phase = Phase::Idle;
        }
        active
    };
    update_title(&handle, &state, &active);
    Ok(state.snapshot())
}

#[tauri::command]
fn remove_server(
    handle: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<Snapshot, String> {
    let active = {
        let mut rt = state.runtime();
        if rt.servers.edit(|s, _| s.remove(&id))? {
            rt.cancel_pending(&state.life);
            rt.active_origin = None;
            rt.phase = Phase::Idle;
        }
        rt.servers.get().active()
    };
    update_title(&handle, &state, &active);
    Ok(state.snapshot())
}

/// The person asked for the list: whatever is still being opened would take
/// the window away from it, so it is given up.
#[tauri::command]
fn open_switcher(state: State<'_, AppState>) -> Snapshot {
    state.runtime().cancel_pending(&state.life);
    state.snapshot()
}

#[tauri::command]
fn return_to_active(handle: AppHandle, state: State<'_, AppState>) {
    match state
        .active_origin()
        .and_then(|origin| Url::parse(&origin).ok())
    {
        Some(url) => show_server(&handle, &state, &url),
        None => show_launcher(&handle, &state),
    }
}

// ---------------------------------------------------------------------------
// The menu
// ---------------------------------------------------------------------------

fn build_menu(handle: &AppHandle, name: &str) -> tauri::Result<Menu<Wry>> {
    let switch = MenuItemBuilder::with_id(MENU_SWITCH, "Switch Server / Workspace…")
        .accelerator("CmdOrCtrl+Shift+S")
        .build(handle)?;
    let reload = MenuItemBuilder::with_id(MENU_RELOAD, "Reload")
        .accelerator("CmdOrCtrl+R")
        .build(handle)?;
    // The app's own Quit: the system's ends a Mac app at once, before its
    // server has stopped.
    let label = if cfg!(target_os = "macos") {
        format!("Quit {name}")
    } else {
        "Quit".into()
    };
    let quit = MenuItemBuilder::with_id(MENU_QUIT, label)
        .accelerator("CmdOrCtrl+Q")
        .build(handle)?;
    let edit = SubmenuBuilder::new(handle, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let workspace = SubmenuBuilder::new(handle, "Workspace")
        .item(&switch)
        .item(&reload)
        .separator();

    if cfg!(target_os = "macos") {
        let app = SubmenuBuilder::new(handle, name)
            .about(None)
            .separator()
            .services()
            .separator()
            .hide()
            .hide_others()
            .show_all()
            .separator()
            .item(&quit)
            .build()?;
        let window = SubmenuBuilder::new(handle, "Window")
            .minimize()
            .maximize()
            .build()?;
        MenuBuilder::new(handle)
            .items(&[&app, &workspace.close_window().build()?, &edit, &window])
            .build()
    } else {
        MenuBuilder::new(handle)
            .items(&[&workspace.item(&quit).build()?, &edit])
            .build()
    }
}

fn on_menu(handle: &AppHandle, state: &AppState, id: &str) {
    match id {
        MENU_SWITCH => {
            {
                let mut rt = state.runtime();
                rt.cancel_pending(&state.life);
                rt.showing_server = false;
            }
            let mut url = state.fixed.launcher.clone();
            url.set_query(Some("view=switcher"));
            if let Some(win) = main_window(handle) {
                let _ = win.navigate(url);
            }
        }
        MENU_RELOAD => {
            if let Some(win) = main_window(handle) {
                let _ = win.eval("window.location.reload();");
            }
        }
        MENU_QUIT => quit(handle, state),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Quitting
// ---------------------------------------------------------------------------

fn quit(handle: &AppHandle, state: &AppState) {
    if !begin_quit(handle, state) {
        handle.exit(0);
    }
}

/// The app was opened a second time. If this copy is on its way out, it starts
/// again when it is done.
fn opened_again(handle: &AppHandle) {
    match handle.try_state::<AppState>() {
        Some(state) if state.quitting.load(Ordering::SeqCst) => {
            state.reopen.store(true, Ordering::SeqCst);
        }
        _ => focus_window(handle),
    }
}

/// Hides the window and exits once the local server has stopped. False when
/// there is nothing to wait for, or it has already begun: exiting may go on.
fn begin_quit(handle: &AppHandle, state: &AppState) -> bool {
    if state.quitting.swap(true, Ordering::SeqCst) {
        return false;
    }
    state.runtime().stop_for_quit(&state.life);
    if state.life.wait_idle(Duration::ZERO) {
        return false;
    }
    for win in handle.webview_windows().values() {
        let _ = win.hide();
    }
    let (handle, state) = (handle.clone(), state.clone());
    thread::spawn(move || {
        state.wait_for_stops();
        handle.exit(0);
    });
    true
}

impl Runtime {
    fn stop_for_quit(&mut self, life: &Arc<Lifecycle>) {
        self.cancel_pending(life);
        self.stop_local(life);
    }
}

impl AppState {
    fn wait_for_stops(&self) {
        let method = self.fixed.server.stop_method();
        self.life.wait_idle(method.timeout() + STOP_GRACE);
    }
}

/// `kill`, Ctrl-C in a terminal, and the terminal closing quit as the menu
/// does.
#[cfg(unix)]
fn quit_on_signals(handle: &AppHandle, state: &AppState) -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGTERM, SIGINT, SIGHUP])?;
    let (handle, state) = (handle.clone(), state.clone());
    thread::spawn(move || {
        for _ in signals.forever() {
            let (app, state) = (handle.clone(), state.clone());
            let _ = handle.run_on_main_thread(move || quit(&app, &state));
        }
    });
    Ok(())
}

// ---------------------------------------------------------------------------
// Starting the app
// ---------------------------------------------------------------------------

fn build_window(app: &tauri::App, state: &AppState) -> Result<(), Box<dyn std::error::Error>> {
    // Made here, not from tauri.conf.json ("create": false), so the rules are
    // in place before the first page loads.
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN && !w.create)
        .ok_or("tauri.conf.json needs a window labelled main with \"create\": false")?;

    let (for_nav, for_new, for_download) = (state.clone(), state.clone(), state.clone());
    let handle = app.handle().clone();
    let downloads = app.path().download_dir().ok();
    let window = WebviewWindowBuilder::from_config(app.handle(), config)?
        .on_navigation(move |url| {
            let goes = navigation(url, for_nav.active_origin().as_deref(), for_nav.fixed.links);
            if goes == Goes::Browser {
                open_outside(&for_nav, url);
            }
            goes == Goes::Here
        })
        .on_new_window(move |url, _| {
            match new_window(&url, for_new.active_origin().as_deref()) {
                Goes::Here => show_server(&handle, &for_new, &url),
                Goes::Browser => open_outside(&for_new, &url),
                Goes::Refused => {}
            }
            NewWindowResponse::Deny
        })
        // Without a handler, macOS cancels every download.
        .on_download(move |_, event| match event {
            DownloadEvent::Requested { url, .. } => {
                may_download(&url, for_download.active_origin().as_deref())
            }
            DownloadEvent::Finished { path, success, .. } => {
                if let (true, Some(file), Some(dir)) = (success, path, &downloads) {
                    if file.starts_with(dir) {
                        reveal(&file);
                    }
                }
                true
            }
            _ => true,
        })
        .build()?;

    let focused = Arc::clone(&state.focused);
    focused.store(window.is_focused().unwrap_or(false), Ordering::SeqCst);
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::Focused(now) = event {
            focused.store(*now, Ordering::SeqCst);
        }
    });
    Ok(())
}

pub fn run(mut context: tauri::Context<Wry>, shell: Shell) -> tauri::Result<()> {
    // Once, before anything else: an update or a move changes the answer.
    let exe = std::env::current_exe().and_then(|exe| exe.canonicalize());
    context.set_assets(Box::new(Launcher::new(&shell.look)));
    let commands = tauri::plugin::Builder::<Wry>::new("goc-desktop")
        .invoke_handler(tauri::generate_handler![
            get_state,
            connect,
            retry,
            add_server,
            update_server,
            remove_server,
            open_switcher,
            return_to_active,
        ])
        .build();

    // First, so a second launch hands over to this one before it does anything.
    let builder = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            opened_again(app)
        }))
        .plugin(commands);
    let app = (shell.extend)(builder)
        .setup(move |app| {
            let handle = app.handle().clone();
            let life = Lifecycle::new(
                app.path().app_data_dir()?,
                app.path().app_config_dir()?,
                shell.log_file,
            );
            let servers = SavedServers::load(&life.config_dir.join(FILE_NAME), shell.http);
            let startup = servers.get().startup();
            let state = AppState {
                fixed: Arc::new(Fixed {
                    name: shell.look.name,
                    http: shell.http,
                    links: shell.links,
                    port_file: shell.port_file,
                    server: shell.server,
                    resources: Resources::find(
                        app.path().resource_dir().map_err(|e| e.to_string()),
                        exe.as_deref().ok().filter(|_| cfg!(target_os = "macos")),
                    ),
                    launcher: launcher_url(),
                }),
                life: Arc::new(life),
                runtime: Arc::new(Mutex::new(Runtime::new(servers))),
                outside: Arc::default(),
                focused: Arc::default(),
                quitting: Arc::default(),
                reopen: Arc::default(),
            };
            app.manage(state.clone());
            app.set_menu(build_menu(&handle, state.fixed.name)?)?;
            let for_menu = state.clone();
            app.on_menu_event(move |handle, event| on_menu(handle, &for_menu, event.id().as_ref()));
            #[cfg(unix)]
            quit_on_signals(&handle, &state)?;
            build_window(app, &state)?;

            // While the owner has still to choose a server, open none unasked.
            if let Some(profile) = startup {
                activate(&handle, &state, profile);
            }
            Ok(())
        })
        .build(context)?;

    app.run(|handle, event| {
        let Some(state) = handle.try_state::<AppState>() else {
            return;
        };
        match event {
            RunEvent::ExitRequested { api, .. } => {
                if begin_quit(handle, &state) {
                    api.prevent_exit();
                }
            }
            // Quitting from the Dock or by AppleScript comes straight here,
            // and the app ends when this returns.
            RunEvent::Exit => {
                state.quitting.store(true, Ordering::SeqCst);
                state.runtime().stop_for_quit(&state.life);
                state.wait_for_stops();
                if state.reopen.load(Ordering::SeqCst) {
                    handle.restart();
                }
            }
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => opened_again(handle),
            _ => {}
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::soon;
    use std::net::TcpListener;

    /// A server that runs `script`; the test itself answers on its port.
    #[cfg(unix)]
    struct Fake {
        script: &'static str,
        /// A step to do first, and its time limit.
        step: Option<(&'static str, Duration)>,
    }

    #[cfg(unix)]
    impl LocalServer for Fake {
        fn prepare(&self, ctx: &StartContext) -> Result<Option<Preparation>, String> {
            Ok(self.step.map(|(script, timeout)| {
                let mut command = Command::new("/bin/sh");
                command.args(["-c", script]).current_dir(ctx.data_dir);
                Preparation::new(command, timeout)
            }))
        }

        fn launch(&self, ctx: &StartContext) -> Result<crate::Launch, String> {
            // Another test may have the port, or start a process that gets the
            // listener it was found with, for a moment.
            let bound = std::cell::OnceCell::new();
            soon("the port is free", || {
                TcpListener::bind(("127.0.0.1", ctx.port)).is_ok_and(|l| bound.set(l).is_ok())
            });
            let listener = bound.into_inner().unwrap();
            thread::spawn(move || {
                while let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.read(&mut [0u8; 512]);
                    if stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").is_err() {
                        break;
                    }
                }
            });
            let mut command = Command::new("/bin/sh");
            command.args(["-c", self.script]).current_dir(ctx.data_dir);
            let first = !ctx.data_dir.join("made").exists();
            Ok(crate::Launch::new(
                command,
                if first { "/" } else { "/made" },
            ))
        }

        fn stop_method(&self) -> crate::StopMethod {
            crate::StopMethod::Terminate(Duration::from_secs(5))
        }
    }

    #[cfg(unix)]
    fn state(dir: &crate::files::tests::TempDir, script: &'static str) -> AppState {
        with_step(dir, script, None)
    }

    #[cfg(unix)]
    fn with_step(
        dir: &crate::files::tests::TempDir,
        script: &'static str,
        step: Option<(&'static str, Duration)>,
    ) -> AppState {
        let (data, config) = (dir.0.join("data"), dir.0.join("config"));
        let http = HttpPolicy::ThisComputer;
        AppState {
            fixed: Arc::new(Fixed {
                name: "Test",
                http,
                links: OutsideLinks::Any,
                port_file: PortFile::Plain("port"),
                server: Box::new(Fake { script, step }),
                resources: Resources::find(Ok(dir.0.clone()), None),
                launcher: launcher_url(),
            }),
            runtime: Arc::new(Mutex::new(Runtime::new(SavedServers::load(
                &config.join(FILE_NAME),
                http,
            )))),
            life: Arc::new(Lifecycle::new(data, config, "app.log")),
            outside: Arc::default(),
            focused: Arc::default(),
            quitting: Arc::default(),
            reopen: Arc::default(),
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_started_server_is_noted_for_the_next_run_and_a_second_copy_leaves_it_alone() {
        let dir = crate::files::tests::TempDir::new();
        let first = state(&dir, "exec sleep 600");
        let opened = start_local(&first, 0, || {}, |_, _| {});
        let note = std::fs::read_to_string(dir.0.join("config/local-server.json"));
        let second = start_local(&state(&dir, "exec sleep 600"), 0, || {}, |_, _| {});
        let server = first.runtime().local.clone().unwrap();
        let alive = server.ended().is_none();
        first.runtime().stop_for_quit(&first.life);
        first.wait_for_stops();

        assert_eq!(opened.unwrap().1, "/");
        let note: serde_json::Value = serde_json::from_str(&note.unwrap()).unwrap();
        assert!(note["pid"].as_u64().unwrap() > 1, "{note}");
        assert_eq!(note["program"], "sh");
        assert!(second.unwrap_err().contains("already open"));
        assert!(alive, "the second copy stopped the first one's server");
    }

    #[cfg(unix)]
    #[test]
    fn a_server_that_answered_and_ended_is_not_opened() {
        let dir = crate::files::tests::TempDir::new();
        let state = state(&dir, "exec sleep 600");
        let opened = start_local(&state, 0, || {}, |_, _| {}).unwrap();
        let mut rt = state.runtime();
        assert!(rt.settle(&state, Ok(opened.clone())).is_some());
        assert_eq!(rt.phase, Phase::Connected);
        rt.local.as_ref().unwrap().stop();
        assert!(rt.settle(&state, Ok(opened)).is_none());
        assert_eq!(rt.phase, Phase::Failed);
        assert!(rt.message.contains("stopped") && rt.local.is_none());
    }

    #[cfg(unix)]
    const LONG: Duration = Duration::from_secs(20);

    #[cfg(unix)]
    fn log(dir: &crate::files::tests::TempDir) -> String {
        std::fs::read_to_string(dir.0.join("data/app.log")).unwrap_or_default()
    }

    /// Whether the process a script named as "child 123" still runs.
    #[cfg(unix)]
    fn child_runs(dir: &crate::files::tests::TempDir) -> bool {
        let log = log(dir);
        let pid = log.lines().find_map(|l| l.strip_prefix("child ")).unwrap();
        let ps = Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&ps.stdout).trim().to_string();
        !state.is_empty() && !state.starts_with('Z')
    }

    #[cfg(unix)]
    #[test]
    fn a_step_is_done_before_the_server_is_asked_for() {
        let dir = crate::files::tests::TempDir::new();
        // It leaves a program behind that will not go when asked, and which must
        // not be there beside the server.
        let step = "(trap '' TERM; while :; do sleep 0.05; done) & echo child $!; \
                    sleep 0.3; echo made > made; echo ready";
        let state = with_step(&dir, "echo serving; exec sleep 600", Some((step, LONG)));
        let said = Mutex::new(Vec::new());
        let show = || said.lock().unwrap().push(state.runtime().message.clone());
        let opened = start_local(&state, 0, show, |_, _| {});
        let left = child_runs(&dir);
        soon("the server runs", || log(&dir).contains("serving"));
        let alive = state.runtime().local.clone().unwrap().ended().is_none();
        let note = std::fs::read_to_string(dir.0.join("config/local-server.json")).unwrap();
        state.runtime().stop_for_quit(&state.life);
        state.wait_for_stops();

        assert_eq!(opened.unwrap().1, "/made");
        assert!(alive && !left);
        let log = log(&dir);
        assert!(log.find("ready") < log.find("serving"), "{log}");
        assert!(note.contains("\"preparing\": false"), "{note}");
        assert_eq!(
            said.into_inner().unwrap(),
            ["Getting Test ready…", "Starting Test…"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_step_that_fails_is_shown_with_the_log_and_no_server_starts() {
        let dir = crate::files::tests::TempDir::new();
        let step = Some(("echo no such table; exit 3", LONG));
        let state = with_step(&dir, "echo serving; exec sleep 600", step);
        let failed = start_local(&state, 0, || {}, |_, _| {});
        assert!(state.runtime().settle(&state, failed).is_none());
        state.wait_for_stops();
        let rt = state.runtime();
        assert_eq!(rt.phase, Phase::Failed);
        assert_eq!(
            rt.message,
            format!(
                "Could not get Test ready (exit status: 3). See {}.",
                dir.0.join("data/app.log").display()
            )
        );
        assert!(rt.local.is_none() && !log(&dir).contains("serving"));
        assert!(log(&dir).contains("no such table"));
    }

    #[cfg(unix)]
    #[test]
    fn a_step_has_its_own_time_and_is_stopped_with_what_it_started() {
        let dir = crate::files::tests::TempDir::new();
        let step = "sleep 600 & echo child $!; wait";
        let step = Some((step, Duration::from_secs(1)));
        let state = with_step(&dir, "echo serving", step);
        let failed = start_local(&state, 0, || {}, |_, _| {});
        assert!(state.runtime().settle(&state, failed).is_none());
        state.wait_for_stops();
        let message = state.runtime().message.clone();
        assert!(
            message.contains("took longer than 1 seconds, so it was stopped. See /"),
            "{message}"
        );
        assert!(!child_runs(&dir) && !log(&dir).contains("serving"));
        assert!(state
            .life
            .stop_leftover(state.fixed.server.stop_method())
            .is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn a_quit_or_a_switch_stops_a_step() {
        let dir = crate::files::tests::TempDir::new();
        let step = "sleep 600 & echo child $!; echo up; wait";
        let state = with_step(&dir, "echo serving", Some((step, LONG * 10)));
        let begun = Instant::now();
        let other = state.clone();
        let start = thread::spawn(move || start_local(&other, 0, || {}, |_, _| {}));
        soon("the step runs", || log(&dir).contains("up"));
        // A second copy of the app does not start one beside it.
        let second = with_step(&dir, "echo serving", Some(("echo second", LONG)));
        let refused = start_local(&second, 0, || {}, |_, _| {}).unwrap_err();
        state.runtime().cancel_pending(&state.life);
        state.wait_for_stops();
        assert_eq!(start.join().unwrap().unwrap_err(), "Cancelled.");
        assert!(begun.elapsed() < LONG);
        assert!(refused.contains("already open"), "{refused}");
        assert!(!child_runs(&dir));
        let log = log(&dir);
        assert!(!log.contains("serving") && !log.contains("second"), "{log}");
    }

    #[test]
    fn a_time_limit_is_said_in_minutes_where_it_is_whole_ones() {
        for (secs, said) in [(60, "60 seconds"), (90, "90 seconds"), (600, "10 minutes")] {
            assert_eq!(spoken(Duration::from_secs(secs)), said);
        }
    }

    fn answer_once(reply: &'static [u8]) -> (u16, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 512];
            let n = stream.read(&mut request).unwrap_or(0);
            let _ = stream.write_all(reply);
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        (port, server)
    }

    #[test]
    fn a_remote_server_must_answer_as_a_web_server() {
        let (port, server) = answer_once(b"HTTP/1.1 500 Oops\r\n\r\n");
        assert_eq!(probe_remote(&format!("http://127.0.0.1:{port}")), Ok(()));
        let request = server.join().unwrap();
        assert!(request.contains(&format!("\r\nHost: 127.0.0.1:{port}\r\n")));

        let (port, server) = answer_once(b"SSH-2.0-OpenSSH\r\n");
        assert!(probe_remote(&format!("http://127.0.0.1:{port}")).is_err());
        server.join().unwrap();

        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        soon("a closed port is reported", || {
            probe_remote(&format!("http://127.0.0.1:{port}")).is_err()
        });
    }

    #[test]
    fn a_remote_server_may_be_an_ipv6_address() {
        let Ok(listener) = TcpListener::bind("[::1]:0") else {
            eprintln!("skipped: no IPv6 on this machine");
            return;
        };
        let port = listener.local_addr().unwrap().port();
        assert_eq!(probe_remote(&format!("https://[::1]:{port}")), Ok(()));

        // Over http it must also answer, asked for by its own name.
        let (mut first, _) = listener.accept().unwrap();
        assert_eq!(first.read(&mut [0u8; 1]).unwrap(), 0);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 512];
            let n = stream.read(&mut request).unwrap();
            stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            String::from_utf8_lossy(&request[..n]).into_owned()
        });
        assert_eq!(probe_remote(&format!("http://[::1]:{port}")), Ok(()));
        let request = server.join().unwrap();
        assert!(request.contains(&format!("\r\nHost: [::1]:{port}\r\n")));
    }
}
