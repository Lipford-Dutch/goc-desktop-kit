//! The bundled server on this computer: its port, starting it, stopping it
//! gently, and finding one that a crashed app left behind.

use crate::files::{create_private_dir, random_hex, system_program, write_private};
use crate::resources::Resources;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const POLL: Duration = Duration::from_millis(100);
const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Next to the saved servers: the server this app started, while it runs.
const RECORD_FILE: &str = "local-server.json";

/// What an app says about the server it bundles.
pub trait LocalServer: Send + Sync + 'static {
    /// The command that serves on `127.0.0.1` at `ctx.port`. The shell sets
    /// its input and output, its process group and, on Windows, no console.
    fn launch(&self, ctx: &StartContext) -> Result<Launch, String>;

    /// The path asked for to tell whether the server is ready.
    fn health_path(&self) -> &str {
        "/"
    }

    /// Whether an answer with this status means it is.
    fn is_healthy(&self, status: u16) -> bool {
        status == 200
    }

    fn stop_method(&self) -> StopMethod;
}

pub struct StartContext<'a> {
    pub resources: &'a Resources,
    /// The app's own data folder. It exists and is private to its owner.
    pub data_dir: &'a Path,
    pub port: u16,
    /// For [`StopMethod::Request`]: what the command must tell the server, best
    /// in its environment, since other people on the computer can read a
    /// command line.
    pub control: &'a Control,
}

impl StartContext<'_> {
    pub fn origin(&self) -> String {
        local_origin(self.port)
    }
}

pub struct Launch {
    pub command: Command,
    /// What to open once it answers, such as `/` or a first-run page.
    pub open_path: String,
}

/// How to ask the server to finish, and how long it may take before it is
/// killed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopMethod {
    /// SIGTERM. Windows has nothing like it for a program without a window,
    /// so there the server is ended at once.
    Terminate(Duration),
    /// The server stops when its standard input closes, on every system.
    CloseInput(Duration),
    /// The server stops when 127.0.0.1 at [`Control::port`] is asked for `path`
    /// followed by [`Control::token`], such as Puma's `/stop?token=`. If it
    /// cannot be asked, or refuses, it is killed without waiting.
    Request {
        path: &'static str,
        timeout: Duration,
    },
}

/// Where a server started with [`StopMethod::Request`] listens for being told
/// to stop, and the secret that shows the app is asking. Both are new at every
/// start.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Control {
    pub port: u16,
    pub token: String,
}

impl Control {
    pub(crate) fn new(server_port: u16) -> Result<Self, String> {
        let mut port = free_port()?;
        while port == server_port {
            port = free_port()?;
        }
        Ok(Self {
            port,
            token: random_hex(24),
        })
    }

    /// False if the server cannot have heard, or said no. One that stops
    /// before it answers has heard.
    fn ask(&self, path: &str) -> bool {
        http_get(self.port, &format!("{path}{}", self.token))
            .is_ok_and(|status| status.is_none_or(|s| (200..300).contains(&s)))
    }
}

impl StopMethod {
    pub(crate) fn timeout(self) -> Duration {
        match self {
            Self::Terminate(t) | Self::CloseInput(t) => t,
            Self::Request { timeout, .. } => timeout,
        }
    }
}

pub(crate) fn local_origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

// ---------------------------------------------------------------------------
// The port
// ---------------------------------------------------------------------------

/// The file an app keeps its local port in, so the server's address, and what
/// the browser part stored for it, survives a restart. Apps keep the file they
/// already have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortFile {
    /// In the data folder, holding just the number.
    Plain(&'static str),
    /// In the config folder, a JSON object from data folder to port.
    ByDataDir(&'static str),
}

impl PortFile {
    /// The port used last if it is free, otherwise a new one, which is saved.
    pub(crate) fn choose(self, config_dir: &Path, data_dir: &Path) -> Result<u16, String> {
        self.choose_with(config_dir, data_dir, port_is_free, free_port)
    }

    fn choose_with(
        self,
        config_dir: &Path,
        data_dir: &Path,
        is_free: impl Fn(u16) -> bool,
        fresh: impl FnOnce() -> Result<u16, String>,
    ) -> Result<u16, String> {
        let key = data_dir.to_string_lossy().to_string();
        let (path, mut map) = match self {
            Self::Plain(name) => {
                let path = data_dir.join(name);
                let port = fs::read_to_string(&path)
                    .ok()
                    .and_then(|raw| raw.trim().parse().ok());
                (path, port.map(|p| (key.clone(), p)).into_iter().collect())
            }
            Self::ByDataDir(name) => {
                let path = config_dir.join(name);
                let map: BTreeMap<String, u16> = fs::read(&path)
                    .ok()
                    .and_then(|raw| serde_json::from_slice(&raw).ok())
                    .unwrap_or_default();
                (path, map)
            }
        };
        if let Some(port) = map.get(&key).copied().filter(|p| *p != 0 && is_free(*p)) {
            return Ok(port);
        }
        let port = fresh()?;
        map.insert(key, port);
        let contents = match self {
            Self::Plain(_) => format!("{port}\n").into_bytes(),
            Self::ByDataDir(_) => serde_json::to_vec_pretty(&map).map_err(|e| e.to_string())?,
        };
        write_private(&path, &contents).map_err(|e| format!("Could not save the port: {e}"))?;
        Ok(port)
    }
}

fn free_port() -> Result<u16, String> {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .map_err(|e| format!("Could not find a free port: {e}"))
}

/// Free means nothing answers there and this app can take it. The connect
/// catches a server bound to every address, which some systems let a loopback
/// bind sit beside.
fn port_is_free(port: u16) -> bool {
    !answers(port) && TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn answers(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok()
}

/// The status the server answers `path` with, if it answers.
pub(crate) fn http_status(port: u16, path: &str) -> Option<u16> {
    http_get(port, path).ok().flatten()
}

/// Asks the server for `path`. An error means the request was not sent; `None`
/// that nothing which reads as an HTTP answer came back.
fn http_get(port: u16, path: &str) -> std::io::Result<Option<u16>> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(250))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes())?;
    // "HTTP/1.1 200" is all that is needed, however it is split up.
    let mut head = Vec::new();
    let _ = stream.take(12).read_to_end(&mut head);
    let head = String::from_utf8_lossy(&head);
    Ok(head
        .strip_prefix("HTTP/1.")
        .and_then(|rest| rest.get(2..5)?.parse().ok()))
}

// ---------------------------------------------------------------------------
// The log
// ---------------------------------------------------------------------------

/// The server's output, and a line of the shell's own now and then.
pub(crate) struct Log {
    path: PathBuf,
}

impl Log {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn open(&self) -> std::io::Result<fs::File> {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
    }

    pub fn line(&self, message: &str) {
        if let Ok(mut file) = self.open() {
            let _ = writeln!(file, "[desktop] {message}");
        }
    }

    /// Before a start: a large log becomes the old one, replacing the last.
    fn trim(&self, max: u64) {
        if fs::metadata(&self.path).is_ok_and(|m| m.len() > max) {
            let mut old = self.path.as_os_str().to_owned();
            old.push(".1");
            let _ = fs::rename(&self.path, old);
        }
    }

    fn outputs(&self) -> (Stdio, Stdio) {
        match self.open().and_then(|f| Ok((f.try_clone()?, f))) {
            Ok((out, err)) => (out.into(), err.into()),
            Err(_) => (Stdio::null(), Stdio::null()),
        }
    }
}

// ---------------------------------------------------------------------------
// The process
// ---------------------------------------------------------------------------

pub(crate) struct ServerProcess {
    pid: u32,
    method: StopMethod,
    control: Control,
    child: Mutex<Child>,
    input: Mutex<Option<ChildStdin>>,
    /// How it ended, as the system says it: "exit status: 1".
    ended: Mutex<Option<String>>,
    done: Condvar,
}

impl ServerProcess {
    pub fn start(
        mut command: Command,
        method: StopMethod,
        control: Control,
        log: &Log,
    ) -> Result<Arc<Self>, String> {
        log.trim(LOG_MAX_BYTES);
        let (out, err) = log.outputs();
        command.stdout(out).stderr(err).stdin(match method {
            StopMethod::CloseInput(_) => Stdio::piped(),
            StopMethod::Terminate(_) | StopMethod::Request { .. } => Stdio::null(),
        });
        // Its own process group, so it and what it starts can be stopped
        // together, and a terminal's Ctrl-C does not reach it.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|e| {
            format!(
                "Could not start {}: {e}.",
                Path::new(command.get_program()).display()
            )
        })?;
        Ok(Arc::new(Self {
            pid: child.id(),
            method,
            control,
            input: Mutex::new(child.stdin.take()),
            child: Mutex::new(child),
            ended: Mutex::new(None),
            done: Condvar::new(),
        }))
    }

    /// Waits for it on another thread; `on_end` runs there once it has ended,
    /// whoever caused it.
    pub fn watch(self: &Arc<Self>, on_end: impl FnOnce(&Arc<Self>, String) + Send + 'static) {
        let this = Arc::clone(self);
        thread::spawn(move || {
            let how = loop {
                match this.child.lock().unwrap().try_wait() {
                    Ok(Some(status)) => break status.to_string(),
                    Ok(None) => {}
                    Err(e) => break format!("unknown: {e}"),
                }
                thread::sleep(POLL);
            };
            *this.ended.lock().unwrap() = Some(how.clone());
            this.done.notify_all();
            on_end(&this, how);
        });
    }

    pub fn ended(&self) -> Option<String> {
        self.ended.lock().unwrap().clone()
    }

    fn wait(&self, timeout: Duration) -> bool {
        let ended = self.ended.lock().unwrap();
        let (ended, _) = self
            .done
            .wait_timeout_while(ended, timeout, |e| e.is_none())
            .unwrap();
        ended.is_some()
    }

    /// Runs `act` only while the process has not been waited for, so its pid
    /// cannot have gone to another process.
    fn while_running(&self, act: impl FnOnce(&mut Child)) {
        let mut child = self.child.lock().unwrap();
        if matches!(child.try_wait(), Ok(None)) {
            act(&mut child);
        }
    }

    /// Asks it to stop and waits; kills it if it does not. Needs [`watch`].
    ///
    /// [`watch`]: Self::watch
    pub fn stop(&self) -> &'static str {
        let (asked, killed) = match self.method {
            StopMethod::CloseInput(_) => {
                drop(self.input.lock().unwrap().take());
                (true, "")
            }
            StopMethod::Terminate(_) => {
                self.while_running(|_| {
                    signal("TERM", &self.pid.to_string());
                });
                (cfg!(unix), "it was ended")
            }
            StopMethod::Request { path, .. } => {
                let mut asked = true;
                self.while_running(|_| asked = self.control.ask(path));
                (asked, "it could not be asked to stop, so it was killed")
            }
        };
        if asked && self.wait(self.method.timeout()) {
            return "it stopped";
        }
        self.while_running(|child| {
            kill_tree(self.pid);
            let _ = child.kill();
        });
        self.wait(Duration::from_secs(5));
        if asked {
            "it did not stop in time, so it was killed"
        } else {
            killed
        }
    }
}

fn quiet(program: &str) -> Option<Command> {
    let mut command = Command::new(system_program(program)?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command.stdin(Stdio::null()).stderr(Stdio::null());
    Some(command)
}

/// Windows has no `kill`, so there this does nothing and says so.
fn signal(signal: &str, target: &str) -> bool {
    quiet("kill").is_some_and(|mut kill| {
        kill.args([&format!("-{signal}"), "--", target])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Kills a server this app started and everything it started: its process
/// group, or on Windows its tree.
fn kill_tree(pid: u32) {
    if cfg!(windows) {
        if let Some(mut taskkill) = quiet("taskkill") {
            let _ = taskkill
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .status();
        }
    } else {
        signal("KILL", &format!("-{pid}"));
    }
}

/// What tells this process from every other that has had or will have its pid:
/// when it started, for one that leads its own group, as every server started
/// here does. Not which program it runs: a start script that ends in `exec`
/// becomes another one and is still the same process.
///
/// Linux counts from the start of the system, in hundredths of a second, so
/// which start of the system it was belongs to it.
#[cfg(target_os = "linux")]
fn identity(pid: u32) -> Option<String> {
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name, which may hold anything: the 3rd field is the group and
    // the 20th the start.
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    let leads = fields.nth(2)? == pid.to_string();
    let started = fields.nth(16)?;
    leads.then(|| format!("{} {started}", boot.trim()))
}

/// To the second. For another process to have the same pid and second, the
/// system would have to go through every pid there is within it.
#[cfg(target_os = "macos")]
fn identity(pid: u32) -> Option<String> {
    let out = quiet("ps")?
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .args(["-o", "pgid=,lstart=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let (group, started) = line.split_once(' ')?;
    (out.status.success() && group == pid.to_string()).then(|| started.trim().to_string())
}

/// To less than a millionth of a second. Windows has no groups to lead.
#[cfg(windows)]
fn identity(pid: u32) -> Option<String> {
    let script = format!(
        "$p = Get-CimInstance Win32_Process -Filter 'ProcessId={pid}'; \
         if ($p) {{ $p.CreationDate.ToUniversalTime().ToString('o') }}"
    );
    let out = quiet("powershell")?
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !line.is_empty()).then_some(line)
}

/// The server that is running, for a later launch to find after a crash.
#[derive(Serialize, Deserialize)]
struct Record {
    /// 0 from just before a start until the server is known.
    pid: u32,
    port: u16,
    data_dir: PathBuf,
    identity: String,
    /// With [`StopMethod::Request`] only.
    control: Option<Control>,
}

/// Starts and stops servers, one at a time, for one data folder.
pub(crate) struct Lifecycle {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub log: Log,
    stopping: Mutex<usize>,
    idle: Condvar,
}

impl Lifecycle {
    pub fn new(data_dir: PathBuf, config_dir: PathBuf, log_file: &str) -> Self {
        Self {
            log: Log::new(data_dir.join(log_file)),
            data_dir,
            config_dir,
            stopping: Mutex::new(0),
            idle: Condvar::new(),
        }
    }

    fn record_path(&self) -> PathBuf {
        self.config_dir.join(RECORD_FILE)
    }

    pub fn prepare_folders(&self) -> Result<(), String> {
        let log_dir = self.log.path().parent().unwrap_or(&self.data_dir);
        for dir in [&self.data_dir, &self.config_dir, log_dir] {
            create_private_dir(dir)
                .map_err(|e| format!("Could not prepare the folder {}: {e}.", dir.display()))?;
        }
        Ok(())
    }

    /// Notes that a server is about to be started on `port`. If the app dies
    /// before [`record`](Self::record), the next launch cannot tell which
    /// process it was, but it can tell that there may be one.
    pub fn record_start(&self, port: u16) {
        self.save_record(&Record {
            pid: 0,
            port,
            data_dir: self.data_dir.clone(),
            identity: String::new(),
            control: None,
        });
    }

    fn save_record(&self, record: &Record) {
        if let Ok(json) = serde_json::to_vec_pretty(record) {
            let _ = write_private(&self.record_path(), &json);
        }
    }

    /// Notes the server that is running, so that the next launch can end it if
    /// this one does not get to.
    pub fn record(&self, server: &ServerProcess, port: u16) {
        let Some(identity) = identity(server.pid) else {
            return;
        };
        self.save_record(&Record {
            pid: server.pid,
            port,
            data_dir: self.data_dir.clone(),
            identity,
            control: matches!(server.method, StopMethod::Request { .. })
                .then(|| server.control.clone()),
        });
    }

    pub fn forget(&self) {
        let _ = fs::remove_file(self.record_path());
    }

    /// Ends a server that an earlier run of the app left on this data folder.
    /// Only a process that is shown to be that server is ever touched. An error
    /// is one there may be, that cannot be shown to be it: starting another
    /// would put two on the same data.
    pub fn stop_leftover(&self, method: StopMethod) -> Result<(), String> {
        let record = fs::read(self.record_path())
            .ok()
            .and_then(|raw| serde_json::from_slice::<Record>(&raw).ok())
            .filter(|r| r.data_dir == self.data_dir);
        if let Some(Record { pid: 0, port, .. }) = record {
            if answers(port) {
                return Err(format!(
                    "The app closed while its local server was starting, and that server may still be running on port {port}. Restart the computer, then open the app again."
                ));
            }
        }
        self.forget();
        // 0 and 1 mean a process group and init to `kill`.
        let Some(record) = record.filter(|r| r.pid > 1 && i32::try_from(r.pid).is_ok()) else {
            return Ok(());
        };
        let still_it = || identity(record.pid).as_deref() == Some(record.identity.as_str());
        if !still_it() {
            return Ok(());
        }
        self.log.line(&format!(
            "an earlier run left its server running (pid {}); stopping it",
            record.pid
        ));
        let asked = match (method, &record.control) {
            (StopMethod::Request { path, .. }, Some(control)) => control.ask(path),
            _ => signal("TERM", &record.pid.to_string()),
        };
        if asked {
            let deadline = Instant::now() + method.timeout();
            while still_it() && Instant::now() < deadline {
                thread::sleep(POLL);
            }
        }
        if still_it() {
            kill_tree(record.pid);
        }
        Ok(())
    }

    /// Stops `server` on another thread, so the window never waits for it.
    /// The next start does ([`wait_idle`](Self::wait_idle)).
    pub fn stop_in_background(self: &Arc<Self>, server: Arc<ServerProcess>) {
        *self.stopping.lock().unwrap() += 1;
        let this = Arc::clone(self);
        thread::spawn(move || {
            this.log.line("stopping the local server");
            let how = server.stop();
            this.log.line(&format!("stopped the local server: {how}"));
            this.forget();
            *this.stopping.lock().unwrap() -= 1;
            this.idle.notify_all();
        });
    }

    /// Whether every stop has finished, waiting up to `timeout` for it.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let count = self.stopping.lock().unwrap();
        let (count, _) = self
            .idle
            .wait_timeout_while(count, timeout, |n| *n > 0)
            .unwrap();
        *count == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::{soon, TempDir};

    #[test]
    fn a_port_is_kept_while_it_is_free_in_both_file_formats() {
        for file in [
            PortFile::Plain("local-port"),
            PortFile::ByDataDir("local-ports.json"),
        ] {
            let dir = TempDir::new();
            let (config, data) = (dir.0.join("config"), dir.0.join("data"));
            fs::create_dir_all(&config).unwrap();
            fs::create_dir_all(&data).unwrap();
            let choose = |free: fn(u16) -> bool, new: u16| {
                file.choose_with(&config, &data, free, || Ok(new)).unwrap()
            };
            assert_eq!(choose(|_| true, 41001), 41001);
            assert_eq!(choose(|_| true, 42002), 41001);
            assert_eq!(choose(|p| p != 41001, 42002), 42002);
            assert_eq!(choose(|_| true, 43003), 42002, "the new one is kept");
        }
    }

    #[test]
    fn port_files_the_apps_already_have_are_read() {
        let dir = TempDir::new();
        fs::write(dir.0.join("local-port"), "41001\n").unwrap();
        let ports = serde_json::json!({ dir.0.to_string_lossy(): 42002, "/other": 43003 });
        fs::write(dir.0.join("local-ports.json"), ports.to_string()).unwrap();
        let never = || panic!("a saved port must be used");
        for (file, port) in [
            (PortFile::Plain("local-port"), 41001),
            (PortFile::ByDataDir("local-ports.json"), 42002),
        ] {
            assert_eq!(file.choose_with(&dir.0, &dir.0, |_| true, never), Ok(port));
        }
        // Another data folder's port is not touched.
        PortFile::ByDataDir("local-ports.json")
            .choose_with(&dir.0, &dir.0, |_| false, || Ok(44004))
            .unwrap();
        let raw = fs::read(dir.0.join("local-ports.json")).unwrap();
        let ports: BTreeMap<String, u16> = serde_json::from_slice(&raw).unwrap();
        assert_eq!(ports["/other"], 43003);
        // A damaged file starts again.
        fs::write(dir.0.join("local-port"), "0").unwrap();
        assert_eq!(
            PortFile::Plain("local-port").choose_with(&dir.0, &dir.0, |_| true, || Ok(45005)),
            Ok(45005)
        );
    }

    #[test]
    fn a_port_in_use_is_not_free() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(!port_is_free(port));
        drop(listener);
        soon("the port is free", || port_is_free(port));
    }

    #[test]
    fn the_health_check_reads_the_status_even_in_pieces() {
        for (parts, status) in [
            (&["HTTP/1.1 200 OK\r\n\r\n"][..], Some(200)),
            (&["HTTP/1", ".1 30", "2 Found\r\n\r\n"], Some(302)),
            (&["HTTP/1.0 503 No\r\n\r\n"], Some(503)),
            (&["SSH-2.0-OpenSSH_9.9\r\n"], None),
            (&[""], None),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0u8; 512]);
                for part in parts {
                    let _ = stream.write_all(part.as_bytes());
                    thread::sleep(Duration::from_millis(20));
                }
            });
            assert_eq!(http_status(port, "/"), status, "{parts:?}");
            server.join().unwrap();
        }
    }

    #[test]
    fn a_large_log_becomes_the_old_one() {
        let dir = TempDir::new();
        let log = Log::new(dir.0.join("app.log"));
        log.line("first");
        log.trim(1024);
        assert!(!dir.0.join("app.log.1").exists());
        log.trim(4);
        log.line("second");
        let read = |name: &str| fs::read_to_string(dir.0.join(name)).unwrap();
        assert_eq!(read("app.log.1"), "[desktop] first\n");
        assert_eq!(read("app.log"), "[desktop] second\n");
    }

    #[cfg(unix)]
    mod processes {
        use super::*;

        fn shell(script: &str) -> Command {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", script]);
            command
        }

        fn control() -> Control {
            Control::new(0).unwrap()
        }

        fn start(dir: &TempDir, script: &str, method: StopMethod) -> Arc<ServerProcess> {
            let log = Log::new(dir.0.join("app.log"));
            let server = ServerProcess::start(shell(script), method, control(), &log).unwrap();
            server.watch(|_, _| {});
            server
        }

        /// Waits until the script has said so in the log.
        fn wait_for(dir: &TempDir, text: &str) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !fs::read_to_string(dir.0.join("app.log"))
                .unwrap_or_default()
                .contains(text)
            {
                assert!(Instant::now() < deadline, "no {text:?} in the log");
                thread::sleep(Duration::from_millis(10));
            }
        }

        const LONG: Duration = Duration::from_secs(20);

        #[test]
        fn a_server_is_asked_to_stop_by_signal_or_by_closing_its_input() {
            let dir = TempDir::new();
            let script = "trap 'echo asked; exit 0' TERM; echo up; while :; do sleep 0.05; done";
            let server = start(&dir, script, StopMethod::Terminate(LONG));
            wait_for(&dir, "up");
            assert_eq!(server.stop(), "it stopped");
            wait_for(&dir, "asked");

            let dir = TempDir::new();
            let server = start(&dir, "cat; echo closed", StopMethod::CloseInput(LONG));
            assert_eq!(server.stop(), "it stopped");
            wait_for(&dir, "closed");
            assert_eq!(server.ended().as_deref(), Some("exit status: 0"));
        }

        /// Answers one request on `control` with `reply`, does `then`, and
        /// gives back the request's first line.
        fn control_server(
            reply: &'static str,
            then: impl FnOnce() + Send + 'static,
        ) -> (Control, thread::JoinHandle<String>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let control = Control {
                port: listener.local_addr().unwrap().port(),
                ..control()
            };
            listener.set_nonblocking(true).unwrap();
            let answer = thread::spawn(move || {
                let deadline = Instant::now() + LONG;
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(_) => assert!(Instant::now() < deadline, "nobody asked"),
                    }
                    thread::sleep(Duration::from_millis(10));
                };
                stream.set_nonblocking(false).unwrap();
                let mut request = [0u8; 512];
                let n = stream.read(&mut request).unwrap();
                let _ = stream.write_all(reply.as_bytes());
                then();
                let request = String::from_utf8_lossy(&request[..n]).into_owned();
                request.lines().next().unwrap().to_string()
            });
            (control, answer)
        }

        #[test]
        fn a_server_is_asked_to_stop_by_a_request_with_its_own_token() {
            let method = StopMethod::Request {
                path: "/stop?token=",
                timeout: LONG,
            };
            // It answers, or it goes without answering: it has heard either way.
            for reply in ["HTTP/1.1 200 OK\r\n\r\n", ""] {
                let dir = TempDir::new();
                let log = Log::new(dir.0.join("app.log"));
                let flag = dir.0.join("stop");
                let made = flag.clone();
                let (control, answer) = control_server(reply, move || fs::write(made, "").unwrap());
                let token = control.token.clone();
                assert_eq!(token.len(), 48);
                let script = format!("until [ -e '{}' ]; do sleep 0.05; done", flag.display());
                let server = ServerProcess::start(shell(&script), method, control, &log).unwrap();
                server.watch(|_, _| {});
                assert_eq!(server.stop(), "it stopped");
                assert_eq!(
                    answer.join().unwrap(),
                    format!("GET /stop?token={token} HTTP/1.1")
                );
            }
        }

        #[test]
        fn a_server_that_refuses_the_request_or_cannot_hear_it_is_killed_at_once() {
            let method = StopMethod::Request {
                path: "/stop?token=",
                timeout: LONG,
            };
            let (refuses, _answer) = control_server("HTTP/1.1 403 No\r\n\r\n", || {});
            for control in [refuses, control()] {
                let dir = TempDir::new();
                let log = Log::new(dir.0.join("app.log"));
                let server =
                    ServerProcess::start(shell("sleep 600"), method, control, &log).unwrap();
                server.watch(|_, _| {});
                let begun = Instant::now();
                assert_eq!(
                    server.stop(),
                    "it could not be asked to stop, so it was killed"
                );
                assert!(begun.elapsed() < LONG);
                assert!(server.ended().is_some());
            }
        }

        #[test]
        fn a_leftover_server_is_asked_by_request_too() {
            let method = StopMethod::Request {
                path: "/stop?token=",
                timeout: Duration::ZERO,
            };
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let (control, answer) = control_server("HTTP/1.1 200 OK\r\n\r\n", || {});
            let token = control.token.clone();
            let server = ServerProcess::start(sleep(), method, control, &life.log).unwrap();
            server.watch(|_, _| {});
            life.record(&server, 9);
            life.stop_leftover(method).unwrap();
            assert!(answer.join().unwrap().contains(&token));
            // It did not stop, so it was killed.
            assert!(server.wait(LONG));
        }

        #[test]
        fn a_server_that_will_not_stop_is_killed_with_what_it_started() {
            let dir = TempDir::new();
            let script = "trap '' TERM; sleep 600 & echo child $!; echo up; wait; sleep 600";
            let server = start(
                &dir,
                script,
                StopMethod::Terminate(Duration::from_millis(300)),
            );
            wait_for(&dir, "up");
            assert_eq!(server.stop(), "it did not stop in time, so it was killed");
            let log = fs::read_to_string(dir.0.join("app.log")).unwrap();
            let child: u32 = log
                .lines()
                .find_map(|l| l.strip_prefix("child "))
                .unwrap()
                .parse()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while signal("0", &child.to_string()) {
                assert!(Instant::now() < deadline, "its child is still running");
                thread::sleep(Duration::from_millis(20));
            }
        }

        #[test]
        fn a_server_that_ends_by_itself_is_noticed() {
            let dir = TempDir::new();
            let log = Log::new(dir.0.join("app.log"));
            let server = ServerProcess::start(
                shell("exit 3"),
                StopMethod::Terminate(LONG),
                control(),
                &log,
            )
            .unwrap();
            let (tell, told) = std::sync::mpsc::channel();
            server.watch(move |_, how| tell.send(how).unwrap());
            assert_eq!(told.recv_timeout(LONG).unwrap(), "exit status: 3");
            assert_eq!(server.stop(), "it stopped");
        }

        fn lifecycle(dir: &TempDir) -> Arc<Lifecycle> {
            let life = Lifecycle::new(dir.0.join("data"), dir.0.join("config"), "app.log");
            life.prepare_folders().unwrap();
            Arc::new(life)
        }

        fn sleep() -> Command {
            let mut command = Command::new("/bin/sleep");
            command.arg("600");
            command
        }

        fn sleeping(life: &Lifecycle) -> Arc<ServerProcess> {
            let server =
                ServerProcess::start(sleep(), StopMethod::Terminate(LONG), control(), &life.log)
                    .unwrap();
            server.watch(|_, _| {});
            server
        }

        #[test]
        fn a_server_left_by_a_crash_is_stopped_at_the_next_start() {
            let dir = TempDir::new();
            let server = sleeping(&lifecycle(&dir));
            lifecycle(&dir).record(&server, 9);
            lifecycle(&dir)
                .stop_leftover(StopMethod::Terminate(LONG))
                .unwrap();
            assert!(server.wait(LONG));
            assert!(!dir.0.join("config").join(RECORD_FILE).exists());
        }

        #[test]
        fn a_start_script_that_becomes_the_server_is_still_recognised() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let script = "echo script; sleep 0.3; echo server; exec sleep 600";
            let log = Log::new(dir.0.join("app.log"));
            let method = StopMethod::Terminate(LONG);
            let server = ServerProcess::start(shell(script), method, control(), &log).unwrap();
            server.watch(|_, _| {});
            // The app dies while the script is still running.
            life.record(&server, 9);
            wait_for(&dir, "server");
            thread::sleep(Duration::from_millis(200));
            life.stop_leftover(method).unwrap();
            assert!(server.wait(LONG), "it was left running");
        }

        #[test]
        fn a_start_the_app_did_not_live_to_record_is_not_doubled() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let method = StopMethod::Terminate(LONG);
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = server.local_addr().unwrap().port();
            life.record_start(port);
            for _ in 0..2 {
                let why = lifecycle(&dir).stop_leftover(method).unwrap_err();
                assert!(why.contains(&port.to_string()), "{why}");
            }
            // With nothing there any more, the next start goes on.
            drop(server);
            soon("the start goes on", || life.stop_leftover(method).is_ok());
            assert!(!dir.0.join("config").join(RECORD_FILE).exists());
        }

        #[test]
        fn a_process_is_known_by_its_start_and_only_if_it_leads_its_group() {
            let same_group = Command::new("/bin/sleep").arg("600").spawn();
            let mut same_group = same_group.unwrap();
            assert_eq!(identity(same_group.id()), None);
            same_group.kill().unwrap();
            same_group.wait().unwrap();
            assert_eq!(identity(same_group.id()), None);

            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let first = sleeping(&life);
            // macOS says when to the second.
            thread::sleep(Duration::from_millis(1100));
            let second = sleeping(&life);
            assert!(identity(first.pid).is_some());
            assert_eq!(identity(first.pid), identity(first.pid));
            assert_ne!(identity(first.pid), identity(second.pid));
            first.stop();
            second.stop();
        }

        #[test]
        fn a_process_that_is_not_the_recorded_server_is_left_alone() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let server = sleeping(&life);
            life.record(&server, 9);
            let path = dir.0.join("config").join(RECORD_FILE);
            let good: serde_json::Value =
                serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            for (field, value) in [
                ("identity", serde_json::json!("another program")),
                ("data_dir", serde_json::json!("/another/folder")),
                ("pid", serde_json::json!(0)),
                ("pid", serde_json::json!(1)),
                ("pid", serde_json::json!(4294967295u32)),
            ] {
                let mut record = good.clone();
                record[field] = value;
                fs::write(&path, record.to_string()).unwrap();
                life.stop_leftover(StopMethod::Terminate(Duration::ZERO))
                    .unwrap();
                assert!(!path.exists());
            }
            fs::write(&path, "not json").unwrap();
            life.stop_leftover(StopMethod::Terminate(Duration::ZERO))
                .unwrap();
            thread::sleep(POLL * 3);
            assert!(server.ended().is_none());
            server.stop();
        }

        #[test]
        fn a_start_waits_for_a_stop_in_the_background() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            assert!(life.wait_idle(Duration::ZERO));
            let server = sleeping(&life);
            life.record(&server, 9);
            life.stop_in_background(server.clone());
            assert!(life.wait_idle(LONG));
            assert!(server.ended().is_some());
            assert!(!dir.0.join("config").join(RECORD_FILE).exists());
        }
    }
}
