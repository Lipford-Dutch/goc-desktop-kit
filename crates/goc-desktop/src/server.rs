//! The bundled server on this computer: its port, starting it, stopping it
//! gently, and finding one that a crashed app left behind.

use crate::files::{create_private_dir, note_private, random_hex, system_program, write_private};
use crate::lock::Lock;
use crate::resources::Resources;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

const POLL: Duration = Duration::from_millis(100);
const LOG_MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Next to the saved servers: the server this app started, while it runs.
const RECORD_FILE: &str = "local-server.json";
/// In the data folder: held by the app that uses it, until it is gone.
const APP_LOCK: &str = "app.lock";
/// In the data folder: held by the server and what it started.
const SERVER_LOCK: &str = "local-server.lock";
/// How long an app that is on its way out has to let go of its lock.
const APP_GRACE: Duration = Duration::from_secs(5);
/// How long what a server started may take to end after it, once asked.
const REST_GRACE: Duration = Duration::from_secs(5);
/// How long one that was killed may take to be gone.
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_secs(2);
/// Where a person ends a program that has no window.
const TASKS: &str = if cfg!(target_os = "macos") {
    "Activity Monitor"
} else if cfg!(windows) {
    "Task Manager"
} else {
    "the system monitor"
};

/// What an app says about the server it bundles.
pub trait LocalServer: Send + Sync + 'static {
    /// What has to be done before the server starts, such as bringing its
    /// database up to date. It runs at every start of the server, to its end,
    /// and only then is [`launch`](Self::launch) asked. See "Before the server"
    /// in docs/SHELL.md.
    fn prepare(&self, _ctx: &StartContext) -> Result<Option<Preparation>, String> {
        Ok(None)
    }

    /// The command that serves on `127.0.0.1` at `ctx.port`. The shell sets
    /// its input and output, its process group and, on Windows, no console.
    /// The server also gets one more open file, which shows that it is alive;
    /// see "The bundled server" in docs/SHELL.md.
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

/// A command that ends by itself, with exit code 0 if the server may start.
pub struct Preparation {
    pub command: Command,
    /// How long it may take before it is stopped. The server's own time to
    /// start begins after it.
    pub timeout: Duration,
    /// As [`Launch::program`].
    pub program: Option<String>,
}

impl Preparation {
    pub fn new(command: Command, timeout: Duration) -> Self {
        Self {
            command,
            timeout,
            program: None,
        }
    }
}

pub struct Launch {
    pub command: Command,
    /// What to open once it answers, such as `/` or a first-run page.
    pub open_path: String,
    /// The server's name in the system's list of processes, for a person to
    /// find. Needed if the command is a script that becomes another program;
    /// otherwise it is the command's own file name.
    pub program: Option<String>,
}

impl Launch {
    pub fn new(command: Command, open_path: impl Into<String>) -> Self {
        Self {
            command,
            open_path: open_path.into(),
            program: None,
        }
    }

    fn program(&self) -> String {
        let file = || Path::new(self.command.get_program()).file_name();
        self.program
            .clone()
            .unwrap_or_else(|| file().unwrap_or_default().to_string_lossy().into_owned())
    }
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

/// What to write in the log of a Rails app that always loads Puma's
/// `tmp_restart`. It reads the lines of `config/puma.rb` and knows no Ruby, so
/// it only finds the plain way to load it: at the start of a line, with no
/// condition after it, and not in a comment or an `if` or `unless` around it
/// that starts and ends at the start of a line too.
pub(crate) fn restart_warning(command: &Command) -> Option<&'static str> {
    let raw = fs::read_to_string(command.get_current_dir()?.join("config/puma.rb")).ok()?;
    // The line that ends the comment or condition this line is in.
    let mut until = None;
    let always = raw.lines().any(|line| {
        let words: Vec<_> = line
            .split('#')
            .next()
            .unwrap_or_default()
            .split([' ', '\t', '(', ')', ':', '"', '\''])
            .filter(|word| !word.is_empty())
            .collect();
        let first = words.first().filter(|word| line.starts_with(**word));
        if until.is_some() {
            if first.copied() == until {
                until = None;
            }
            return false;
        }
        match first {
            Some(&"=begin") => until = Some("=end"),
            Some(&("if" | "unless")) if words.last() != Some(&"end") => until = Some("end"),
            Some(&"plugin") => return words[1..] == ["tmp_restart"],
            _ => {}
        }
        false
    });
    always.then_some(
        "warning for the app's developer: config/puma.rb always loads the plugin tmp_restart. A server that restarts itself is lost to the desktop app, and on macOS the tmp/restart.txt it writes inside the installed app breaks the app's signature. Load it only outside the desktop app",
    )
}

// ---------------------------------------------------------------------------
// The process
// ---------------------------------------------------------------------------

pub(crate) struct ServerProcess {
    pid: u32,
    /// What the log calls it.
    called: &'static str,
    method: StopMethod,
    control: Control,
    child: Mutex<Child>,
    input: Mutex<Option<ChildStdin>>,
    #[cfg(windows)]
    job: Option<job::Job>,
    end: Mutex<End>,
    changed: Condvar,
}

#[derive(Default)]
struct End {
    /// How it ended, as the system says it: "exit status: 1".
    how: Option<String>,
    /// With exit code 0.
    well: bool,
    /// What it started has ended too.
    all: bool,
}

impl ServerProcess {
    pub fn start(
        mut command: Command,
        method: StopMethod,
        control: Control,
        log: &Log,
        lock: Lock,
        called: &'static str,
        made: impl FnOnce(u32),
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
        let mut child = lock.spawn(&mut command, made).map_err(|e| {
            format!(
                "Could not start {}: {e}.",
                Path::new(command.get_program()).display()
            )
        })?;
        Ok(Arc::new(Self {
            pid: child.id(),
            called,
            method,
            control,
            #[cfg(windows)]
            job: job::Job::of(&child),
            input: Mutex::new(child.stdin.take()),
            child: Mutex::new(child),
            end: Mutex::default(),
            changed: Condvar::new(),
        }))
    }

    /// Waits for it on another thread; `on_end` runs there once it has ended,
    /// whoever caused it. Then what it started is ended too.
    pub fn watch(self: &Arc<Self>, on_end: impl FnOnce(&Arc<Self>, String) + Send + 'static) {
        let this = Arc::clone(self);
        thread::spawn(move || {
            let (how, well) = loop {
                match has_ended(&mut this.child.lock().unwrap()) {
                    Ok(Some(status)) => break (status.to_string(), status.success()),
                    Ok(None) => {}
                    Err(e) => break (format!("unknown: {e}"), false),
                }
                thread::sleep(POLL);
            };
            {
                let mut end = this.end.lock().unwrap();
                end.how = Some(how.clone());
                end.well = well;
            }
            this.changed.notify_all();
            on_end(&this, how);
            this.end_rest();
            let _ = this.child.lock().unwrap().wait();
            this.end.lock().unwrap().all = true;
            this.changed.notify_all();
        });
    }

    #[cfg(unix)]
    fn end_rest(&self) {
        end_group(self.pid);
    }

    #[cfg(windows)]
    fn end_rest(&self) {
        if let Some(job) = &self.job {
            job.end(REST_GRACE);
        }
    }

    pub fn ended(&self) -> Option<String> {
        self.end.lock().unwrap().how.clone()
    }

    pub fn ended_well(&self) -> bool {
        self.end.lock().unwrap().well
    }

    fn wait_until(&self, timeout: Duration, done: impl Fn(&End) -> bool) -> bool {
        let end = self.end.lock().unwrap();
        let (end, _) = self
            .changed
            .wait_timeout_while(end, timeout, |end| !done(end))
            .unwrap();
        done(&end)
    }

    fn wait(&self, timeout: Duration) -> bool {
        self.wait_until(timeout, |end| end.how.is_some())
    }

    /// Runs `act` only while the process has not ended, and so cannot have been
    /// waited for: its pid has not gone to another process.
    fn while_running(&self, act: impl FnOnce(&mut Child)) {
        let mut child = self.child.lock().unwrap();
        if matches!(has_ended(&mut child), Ok(None)) {
            act(&mut child);
        }
    }

    /// Asks it to stop and waits; kills it if it does not. Returns when what
    /// it started has ended too. Needs [`watch`].
    ///
    /// [`watch`]: Self::watch
    pub fn stop(&self) -> &'static str {
        let how = self.stop_leader();
        self.wait_until(REST_GRACE * 2, |end| end.all);
        how
    }

    fn stop_leader(&self) -> &'static str {
        if self.ended().is_some() {
            return "it had ended";
        }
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

/// How a process ended, if it has, without waiting for it. Until that is done
/// the system keeps its number, so what it left in its group can be ended by
/// that number and nothing else can.
#[cfg(unix)]
fn has_ended(child: &mut Child) -> std::io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    // SAFETY: zeros are a valid siginfo_t, and waitid only writes to it.
    let (done, info) = unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        (libc::waitid(libc::P_PID, child.id(), &mut info, how), info)
    };
    if done != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: waitid fills in both, or leaves the zeros if it has not ended.
    let (pid, status) = unsafe { (info.si_pid(), info.si_status()) };
    if pid == 0 {
        return Ok(None);
    }
    // Put together again as `wait` gives it.
    Ok(Some(ExitStatus::from_raw(match info.si_code {
        libc::CLD_EXITED => (status & 0xff) << 8,
        libc::CLD_DUMPED => status | 0x80,
        _ => status,
    })))
}

/// An open handle keeps the number, and `Child` has one.
#[cfg(windows)]
fn has_ended(child: &mut Child) -> std::io::Result<Option<ExitStatus>> {
    child.try_wait()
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

/// Ends what a server left in its group when it ended: asks, then kills. No
/// other process or group is given the group's number while one of them lives,
/// or while the server has not been waited for. A server an earlier run left is
/// not this app's to wait for; there only the first holds.
#[cfg(unix)]
fn end_group(pid: u32) {
    if !group_runs(pid) {
        return;
    }
    let group = format!("-{pid}");
    // A killed one still takes a moment to go, and has its files, the lock too,
    // until then.
    for (name, grace) in [("TERM", REST_GRACE), ("KILL", KILL_GRACE)] {
        signal(name, &group);
        let deadline = Instant::now() + grace;
        while Instant::now() < deadline {
            if !group_runs(pid) {
                return;
            }
            thread::sleep(POLL);
        }
    }
}

/// Whether anything in the group still runs. One that has ended and was not
/// waited for does not, but Linux lets it be signalled as if it did.
#[cfg(target_os = "linux")]
fn group_runs(group: u32) -> bool {
    let runs = |stat: String| {
        // The state, the group as the 3rd field, and how many threads as the
        // 18th. Of a program whose first thread ended before the others, the
        // state is that of the first.
        let mut fields = stat.split_whitespace();
        let state = fields.next()?;
        let same = fields.nth(1)? == group.to_string();
        let threads: u32 = fields.nth(14)?.parse().ok()?;
        Some(same && (!matches!(state, "Z" | "X") || threads > 1))
    };
    let Ok(processes) = fs::read_dir("/proc") else {
        return signal("0", &format!("-{group}"));
    };
    processes
        .flatten()
        .filter_map(|entry| after_name(&entry.path()))
        .any(|stat| runs(stat).unwrap_or(false))
}

/// What Linux says of a process after its name, from its folder in `/proc`. The
/// name may hold anything, a `)` too, and need not be text: Linux cuts it at 15
/// bytes, in the middle of a letter if that is where they end.
#[cfg(target_os = "linux")]
fn after_name(process: &Path) -> Option<String> {
    let stat = fs::read(process.join("stat")).ok()?;
    let name_end = stat.iter().rposition(|&byte| byte == b')')?;
    Some(String::from_utf8_lossy(&stat[name_end + 1..]).into_owned())
}

/// macOS refuses to signal a group in which all have ended.
#[cfg(all(unix, not(target_os = "linux")))]
fn group_runs(group: u32) -> bool {
    signal("0", &format!("-{group}"))
}

/// Windows has no groups, and no way to ask. A job holds a process and all it
/// starts, but only this app's own handle leads to it, so a later run cannot
/// find it again.
#[cfg(windows)]
mod job {
    use super::POLL;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::process::Child;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
        QueryInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    };

    pub struct Job(OwnedHandle);

    impl Job {
        pub fn of(child: &Child) -> Option<Self> {
            // SAFETY: a null name and null rights are allowed, and the handle
            // is this function's own.
            let job = unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    return None;
                }
                Self(OwnedHandle::from_raw_handle(handle))
            };
            // SAFETY: both handles are open.
            let held =
                unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), child.as_raw_handle()) };
            (held != 0).then_some(job)
        }

        fn is_empty(&self) -> bool {
            let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            // SAFETY: `info` is what this question is answered in, and as long
            // as it says.
            let known = unsafe {
                QueryInformationJobObject(
                    self.0.as_raw_handle(),
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                    std::ptr::null_mut(),
                )
            };
            known != 0 && info.ActiveProcesses == 0
        }

        /// Gives what is left the time to end by itself, then ends it.
        pub fn end(&self, grace: Duration) {
            let deadline = Instant::now() + grace;
            while !self.is_empty() {
                if Instant::now() >= deadline {
                    // SAFETY: the handle is open.
                    unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) };
                    return;
                }
                std::thread::sleep(POLL);
            }
        }
    }
}

/// What tells this process from every other that has had or will have its pid:
/// when it started, for one that leads its own group, as every server started
/// here does. Not which program it runs: a start script that ends in `exec`
/// becomes another one and is still the same process.
///
/// The system itself is asked and no other program, which would take its time: a
/// server whose app dies before it is noted cannot be stopped by the next start.
///
/// Linux counts from the start of the system, in hundredths of a second, so
/// which start of the system it was belongs to it.
#[cfg(target_os = "linux")]
fn identity(pid: u32) -> Option<String> {
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let stat = after_name(Path::new(&format!("/proc/{pid}")))?;
    // The 3rd field is the group and the 20th the start.
    let mut fields = stat.split_whitespace();
    let leads = fields.nth(2)? == pid.to_string();
    let started = fields.nth(16)?;
    leads.then(|| format!("{} {started}", boot.trim()))
}

/// macOS says it to the millionth of a second.
#[cfg(target_os = "macos")]
fn identity(pid: u32) -> Option<String> {
    let asked = libc::pid_t::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is as long as is said here, and is read only if the system
    // has written all of it. One that has ended is not found.
    let info = unsafe {
        let to = info.as_mut_ptr().cast();
        if libc::proc_pidinfo(asked, libc::PROC_PIDTBSDINFO, 0, to, size) != size {
            return None;
        }
        info.assume_init()
    };
    (info.pbi_pgid == pid).then(|| format!("{}.{:06}", info.pbi_start_tvsec, info.pbi_start_tvusec))
}

/// To less than a millionth of a second. Windows has no groups to lead.
#[cfg(windows)]
fn identity(pid: u32) -> Option<String> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{FILETIME, WAIT_TIMEOUT};
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE,
    };
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
    // SAFETY: any number may be asked for, and the handle is this function's own.
    let process = unsafe {
        let handle = OpenProcess(rights, 0, pid);
        if handle.is_null() {
            return None;
        }
        OwnedHandle::from_raw_handle(handle)
    };
    let mut times = [FILETIME::default(); 4];
    let [started, ended, kernel, user] = &mut times;
    // SAFETY: the handle is open, and all four times are written to only.
    let known = unsafe { GetProcessTimes(process.as_raw_handle(), started, ended, kernel, user) };
    // One that has ended can still be opened while somebody has a handle of it.
    // SAFETY: the handle is open.
    let runs = unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } == WAIT_TIMEOUT;
    let started = u64::from(started.dwHighDateTime) << 32 | u64::from(started.dwLowDateTime);
    (known != 0 && runs).then(|| started.to_string())
}

/// The same, as earlier versions of the shell noted it, with a colon in it: the
/// app may have been updated since. Only to read, as `ps` and PowerShell take
/// their time.
#[cfg(target_os = "macos")]
fn earlier_identity(pid: u32) -> Option<String> {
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

#[cfg(windows)]
fn earlier_identity(pid: u32) -> Option<String> {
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

/// Linux has always noted it in the one form.
#[cfg(target_os = "linux")]
fn earlier_identity(_: u32) -> Option<String> {
    None
}

/// Whether `pid` is still the process that was noted as `noted`.
fn is_still(pid: u32, noted: &str) -> bool {
    let now = if noted.contains(':') {
        earlier_identity(pid)
    } else {
        identity(pid)
    };
    now.as_deref() == Some(noted)
}

/// The server that is running, for a later launch to find after a crash.
#[derive(Serialize, Deserialize)]
struct Record {
    /// 0 if an earlier version of the shell died before it knew it.
    pid: u32,
    /// It is the step before the server, which is asked to stop by a signal
    /// whatever the server's own way is.
    #[serde(default)]
    preparing: bool,
    port: u16,
    data_dir: PathBuf,
    /// The file name of what was started, for a person to look for.
    program: String,
    identity: String,
    /// With [`StopMethod::Request`] only.
    control: Option<Control>,
}

/// What the log calls a server, or the step before it.
fn called(preparing: bool) -> &'static str {
    if preparing {
        "the preparation step"
    } else {
        "the local server"
    }
}

/// Starts and stops servers, one at a time, for one data folder.
pub(crate) struct Lifecycle {
    pub data_dir: PathBuf,
    pub config_dir: PathBuf,
    pub log: Log,
    /// Kept from the first local start until the app is gone.
    app_lock: Mutex<Option<Lock>>,
    stopping: Mutex<usize>,
    idle: Condvar,
}

impl Lifecycle {
    pub fn new(data_dir: PathBuf, config_dir: PathBuf, log_file: &str) -> Self {
        Self {
            // Put together again with the system's own separator, as it is shown.
            log: Log::new(data_dir.join(log_file).components().collect()),
            data_dir,
            config_dir,
            app_lock: Mutex::default(),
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

    /// Takes the data folder for this copy of the app. A second launch normally
    /// never gets here, but what hands it over to the first can be missing.
    pub fn claim(&self) -> Result<(), String> {
        let mut held = self.app_lock.lock().unwrap();
        if held.is_none() {
            let lock = Lock::take(&self.data_dir.join(APP_LOCK), APP_GRACE)?;
            *held = Some(lock.ok_or(
                "This app is already open, and only one copy can use the local workspace. Use the other window, or quit it and press Retry.",
            )?);
        }
        Ok(())
    }

    /// Starts the server, which gets `lock`, and notes it for a later launch.
    pub fn start(
        &self,
        launch: Launch,
        method: StopMethod,
        control: Control,
        port: u16,
        lock: Lock,
    ) -> Result<Arc<ServerProcess>, String> {
        self.start_noted(launch, method, control, port, lock, false)
    }

    /// Starts the step before the server, by the same rules.
    pub fn start_preparation(
        &self,
        step: Preparation,
        timeout: Duration,
        control: Control,
        port: u16,
        lock: Lock,
    ) -> Result<Arc<ServerProcess>, String> {
        let launch = Launch {
            command: step.command,
            open_path: String::new(),
            program: step.program,
        };
        let method = StopMethod::Terminate(timeout);
        self.start_noted(launch, method, control, port, lock, true)
    }

    fn start_noted(
        &self,
        launch: Launch,
        method: StopMethod,
        control: Control,
        port: u16,
        lock: Lock,
        preparing: bool,
    ) -> Result<Arc<ServerProcess>, String> {
        let program = launch.program();
        let to_ask = matches!(method, StopMethod::Request { .. }).then(|| control.clone());
        // Whole from the first, so that the next launch can end the process if
        // this one does not get to.
        let note = |pid| match identity(pid) {
            Some(identity) => self.save_record(&Record {
                pid,
                preparing,
                port,
                data_dir: self.data_dir.clone(),
                program,
                identity,
                control: to_ask,
            }),
            None => self.forget(), // It has ended.
        };
        ServerProcess::start(
            launch.command,
            method,
            control,
            &self.log,
            lock,
            called(preparing),
            note,
        )
        .inspect_err(|_| self.forget())
    }

    fn save_record(&self, record: &Record) {
        if let Ok(json) = serde_json::to_vec_pretty(record) {
            let _ = note_private(&self.record_path(), &json);
        }
    }

    fn read_record(&self) -> Option<Record> {
        let raw = fs::read(self.record_path()).ok()?;
        serde_json::from_slice(&raw)
            .ok()
            .filter(|r: &Record| r.data_dir == self.data_dir)
    }

    fn forget(&self) {
        let _ = fs::remove_file(self.record_path());
    }

    /// Ends a server that an earlier run of the app left on this data folder,
    /// and gives the lock for the next one. Only a process that is shown to be
    /// that server is ever touched. An error is one that still runs and cannot
    /// be shown to be it: starting another would put two on the same data.
    pub fn stop_leftover(&self, method: StopMethod) -> Result<Lock, String> {
        let record = self.read_record();
        if let Some(record) = &record {
            self.stop_recorded(record, method);
        }
        // Its input closed when the app that had it went.
        let wait = match method {
            StopMethod::CloseInput(timeout) => timeout,
            StopMethod::Terminate(_) | StopMethod::Request { .. } => Duration::ZERO,
        };
        if let Some(lock) = Lock::take(&self.data_dir.join(SERVER_LOCK), wait)? {
            self.forget();
            return Ok(lock);
        }
        self.log
            .line("not starting: a server from an earlier run still has its lock");
        // Without a note nobody can say which one in the list it is.
        let (port, quit) = match record {
            Some(r) => (
                format!(" on port {}", r.port),
                format!("quit {} in {TASKS}, or ", r.program),
            ),
            None => Default::default(),
        };
        Err(format!(
            "The local server from an earlier run is still running{port}. Wait a few seconds and press Retry. If this stays, {quit}restart the computer."
        ))
    }

    fn stop_recorded(&self, record: &Record, method: StopMethod) {
        // 0 and 1 mean a process group and init to `kill`.
        if record.pid <= 1 || i32::try_from(record.pid).is_err() {
            return;
        }
        let still_it = || is_still(record.pid, &record.identity);
        if !still_it() {
            return;
        }
        self.log.line(&format!(
            "{} from an earlier run is still running (pid {}); stopping it",
            called(record.preparing),
            record.pid
        ));
        let method = if record.preparing {
            StopMethod::Terminate(method.timeout())
        } else {
            method
        };
        let asked = match (method, &record.control) {
            (StopMethod::Request { path, .. }, Some(control)) => control.ask(path),
            (StopMethod::CloseInput(_), _) => true,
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
        #[cfg(unix)]
        end_group(record.pid);
    }

    /// Stops `server` on another thread, so the window never waits for it.
    /// The next start does ([`wait_idle`](Self::wait_idle)).
    pub fn stop_in_background(self: &Arc<Self>, server: Arc<ServerProcess>) {
        *self.stopping.lock().unwrap() += 1;
        let this = Arc::clone(self);
        thread::spawn(move || {
            let how = server.stop();
            this.log
                .line(&format!("{} is stopped: {how}", server.called));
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
    fn a_rails_app_that_may_restart_itself_is_told_of() {
        let dir = TempDir::new();
        let mut command = Command::new("ruby");
        assert!(restart_warning(&command).is_none());
        command.current_dir(&dir.0);
        assert!(restart_warning(&command).is_none(), "no config/puma.rb");
        fs::create_dir(dir.0.join("config")).unwrap();
        for (line, warns) in [
            ("plugin :tmp_restart", true),
            ("plugin :tmp_restart # for bin/rails restart", true),
            ("plugin \"tmp_restart\"", true),
            ("plugin(:tmp_restart)\r", true),
            ("# plugin :tmp_restart", false),
            ("plugin :tmp_restart unless ENV[\"DESKTOP\"]", false),
            ("unless ENV[\"DESKTOP\"]\n  plugin :tmp_restart\nend", false),
            ("plugin :solid_queue", false),
            ("unless ENV[\"DESKTOP\"]\nplugin :tmp_restart\nend", false),
            ("if(ENV[\"PORT\"])\nplugin :tmp_restart\nend # if", false),
            ("=begin\nend\nplugin :tmp_restart\n=end", false),
            // What comes after one of these is outside it again.
            ("unless a\n  if b\n  end\nend\nplugin :tmp_restart", true),
            ("if a then b end\nplugin :tmp_restart", true),
            ("=begin\n=end\nplugin :tmp_restart", true),
        ] {
            let puma = format!("port 3000\n{line}\npidfile \"a\"\n");
            fs::write(dir.0.join("config/puma.rb"), puma).unwrap();
            assert_eq!(restart_warning(&command).is_some(), warns, "{line}");
        }
    }

    #[test]
    fn the_logs_path_is_shown_as_the_system_writes_one() {
        let (data, config) = (PathBuf::from("data"), PathBuf::new());
        let life = Lifecycle::new(data, config, "logs/desktop.log");
        let own = ["data", "logs", "desktop.log"].join(std::path::MAIN_SEPARATOR_STR);
        assert_eq!(life.log.path().display().to_string(), own);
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

    fn noted(life: &Lifecycle) -> serde_json::Value {
        serde_json::from_slice(&fs::read(life.record_path()).unwrap()).unwrap()
    }

    fn amend(life: &Lifecycle, change: impl FnOnce(&mut serde_json::Value)) {
        let mut note = noted(life);
        change(&mut note);
        fs::write(life.record_path(), note.to_string()).unwrap();
    }

    /// Writes the note of a server on port 9 as version 0.2.0 of the shell did,
    /// and says how that told the process from others.
    fn note_as_before(life: &Lifecycle, pid: u32) -> String {
        let how = if cfg!(target_os = "linux") {
            identity(pid)
        } else {
            earlier_identity(pid)
        }
        .unwrap();
        let (folder, how_json) = (serde_json::json!(life.data_dir), serde_json::json!(how));
        let note = format!(
            r#"{{"pid": {pid}, "preparing": false, "port": 9, "data_dir": {folder}, "program": "sleep", "identity": {how_json}, "control": null}}"#
        );
        fs::write(life.record_path(), note).unwrap();
        how
    }

    #[cfg(windows)]
    mod windows {
        use super::*;
        use std::os::windows::process::CommandExt;

        const LONG: Duration = Duration::from_secs(60);
        const METHOD: StopMethod = StopMethod::Terminate(Duration::ZERO);

        fn begin(life: &Lifecycle, command: Command) -> Arc<ServerProcess> {
            life.prepare_folders().unwrap();
            let lock = life.stop_leftover(METHOD).unwrap();
            let control = Control::new(0).unwrap();
            let server = life
                .start(Launch::new(command, "/"), METHOD, control, 9, lock)
                .unwrap();
            server.watch(|_, _| {});
            server
        }

        fn ping() -> Command {
            let mut command = Command::new("ping");
            command.args(["-n", "300", "127.0.0.1"]);
            command
        }

        fn lifecycle(dir: &TempDir) -> Lifecycle {
            Lifecycle::new(dir.0.join("data"), dir.0.join("config"), "app.log")
        }

        #[test]
        fn what_a_server_started_keeps_its_lock_and_ends_after_it() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let mut command = Command::new("cmd");
            command.raw_arg("/d /c start /b ping -n 300 127.0.0.1");
            let server = begin(&life, command);
            assert!(server.wait(LONG));
            let held = life.stop_leftover(METHOD).is_err();
            server.stop();
            assert!(held, "what it started does not have the lock");
            assert!(life.stop_leftover(METHOD).is_ok());
        }

        #[test]
        fn a_process_is_told_from_others_until_it_ends() {
            let mut children =
                [ping(), ping()].map(|mut c| c.stdout(Stdio::null()).spawn().unwrap());
            let found = children.each_ref().map(|c| identity(c.id()));
            let again = identity(children[0].id());
            for child in &mut children {
                child.kill().unwrap();
                child.wait().unwrap();
            }
            assert!(found[0].is_some() && found[0] == again && found[0] != found[1]);
            // The handle is still open here.
            assert_eq!(identity(children[0].id()), None);
        }

        #[test]
        fn a_leftover_is_ended_only_if_it_was_recorded() {
            let dir = TempDir::new();
            let server = begin(&lifecycle(&dir), ping());
            let note = noted(&lifecycle(&dir));
            // As earlier versions of the shell noted a start at first.
            amend(&lifecycle(&dir), |n| {
                n["pid"] = 0.into();
                n["identity"] = "".into();
            });
            let refused = lifecycle(&dir).stop_leftover(METHOD).err();
            amend(&lifecycle(&dir), |n| *n = note);
            let alive = server.ended().is_none();
            let stopped = lifecycle(&dir).stop_leftover(METHOD).is_ok();
            let ended = server.wait(LONG);
            server.stop();
            assert!(refused.unwrap().contains("quit ping in Task Manager"));
            assert!(alive && stopped && ended);
        }

        #[test]
        fn a_server_is_noted_whole_by_the_time_its_start_returns() {
            let dir = TempDir::new();
            let server = begin(&lifecycle(&dir), ping());
            let note = noted(&lifecycle(&dir));
            let is = identity(server.pid);
            server.stop();
            assert_eq!(note["pid"], server.pid);
            assert!(is.is_some() && note["identity"].as_str() == is.as_deref());
        }

        #[test]
        fn a_server_an_earlier_version_noted_is_stopped() {
            let dir = TempDir::new();
            let server = begin(&lifecycle(&dir), ping());
            let was = note_as_before(&lifecycle(&dir), server.pid);
            let stopped = lifecycle(&dir).stop_leftover(METHOD).is_ok();
            let ended = server.wait(LONG);
            server.stop();
            assert!(was.contains(':'), "{was}");
            assert!(stopped && ended);
        }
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

        /// A server that does not outlive its test, whatever that finds.
        struct Running(Arc<ServerProcess>);

        impl std::ops::Deref for Running {
            type Target = Arc<ServerProcess>;
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }

        impl Drop for Running {
            fn drop(&mut self) {
                kill_tree(self.0.pid);
            }
        }

        fn lifecycle(dir: &TempDir) -> Arc<Lifecycle> {
            let life = Lifecycle::new(dir.0.join("data"), dir.0.join("config"), "app.log");
            life.prepare_folders().unwrap();
            Arc::new(life)
        }

        fn begin(
            life: &Lifecycle,
            command: Command,
            method: StopMethod,
            control: Control,
        ) -> Running {
            let lock = life.stop_leftover(method).unwrap();
            let server = life
                .start(Launch::new(command, "/"), method, control, 9, lock)
                .unwrap();
            server.watch(|_, _| {});
            Running(server)
        }

        fn start(dir: &TempDir, script: &str, method: StopMethod) -> Running {
            begin(&lifecycle(dir), shell(script), method, control())
        }

        fn log(dir: &TempDir) -> String {
            fs::read_to_string(dir.0.join("data/app.log")).unwrap_or_default()
        }

        /// The process a script said it started, as "child 123".
        fn child(dir: &TempDir) -> String {
            // Either may be written first.
            wait_for(dir, "up");
            wait_for(dir, "child ");
            let log = log(dir);
            log.lines()
                .find_map(|l| l.strip_prefix("child "))
                .unwrap()
                .into()
        }

        /// Waits until the script has said so in the log.
        fn wait_for(dir: &TempDir, text: &str) {
            soon(text, || log(dir).contains(text));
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
                let flag = dir.0.join("stop");
                let made = flag.clone();
                let (control, answer) = control_server(reply, move || fs::write(made, "").unwrap());
                let token = control.token.clone();
                assert_eq!(token.len(), 48);
                let script = format!("until [ -e '{}' ]; do sleep 0.05; done", flag.display());
                let server = begin(&lifecycle(&dir), shell(&script), method, control);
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
                let server = begin(&lifecycle(&dir), shell("sleep 600"), method, control);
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
            let server = begin(&life, sleep(), method, control);
            life.stop_leftover(method).unwrap();
            assert!(answer.join().unwrap().contains(&token));
            // It did not stop, so it was killed.
            assert!(server.wait(LONG));
        }

        /// As `ps` shows it: "Z" for one that ended and was not waited for,
        /// nothing for one that is gone.
        fn state(pid: &str) -> String {
            let ps = Command::new("ps")
                .args(["-o", "stat=", "-p", pid])
                .output()
                .unwrap();
            String::from_utf8_lossy(&ps.stdout).trim().to_string()
        }

        /// Fails if `pid` still runs. One that was killed may take a moment to
        /// go (macOS shows it in state E), and keeps its number until its
        /// parent has taken note, which for an orphan is the system: it still
        /// answers a signal then, but its state is Z.
        fn assert_ended(pid: &str) {
            let since = Instant::now();
            loop {
                let state = state(pid);
                if state.is_empty() || state.starts_with('Z') {
                    return;
                }
                assert!(
                    since.elapsed() < Duration::from_secs(2),
                    "{pid} is still running, in state {state}"
                );
                thread::sleep(Duration::from_millis(20));
            }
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
            assert_ended(&child(&dir));
        }

        #[test]
        fn what_a_server_started_ends_with_it_however_it_ends() {
            let method = StopMethod::Terminate(LONG);
            let start_child = "sleep 600 & echo child $!; echo up;";
            let until_asked = "trap 'exit 0' TERM; while :; do sleep 0.05; done";
            let script = format!("{start_child} {until_asked}");

            // The app stops it.
            let dir = TempDir::new();
            let server = start(&dir, &script, method);
            let left = child(&dir);
            assert_eq!(server.stop(), "it stopped");
            assert_ended(&left);

            // The next run does.
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let _server = begin(&life, shell(&script), method, control());
            let left = child(&dir);
            life.stop_leftover(method).unwrap();
            assert_ended(&left);

            // It ends by itself, and its child will not go when asked.
            let dir = TempDir::new();
            let stubborn = "(trap '' TERM; echo up; while :; do sleep 0.05; done) & echo child $!";
            let life = lifecycle(&dir);
            let script = format!("{stubborn}; sleep 0.3; exit 3");
            let server = begin(&life, shell(&script), method, control());
            let left = child(&dir);
            assert!(server.wait(LONG));
            life.stop_in_background(server.clone());
            assert!(life.wait_idle(LONG));
            assert_ended(&left);
        }

        /// Linux cuts a name at 15 bytes, here inside its last letter.
        #[cfg(target_os = "linux")]
        #[test]
        fn a_process_is_seen_whatever_bytes_its_name_holds() {
            use std::os::unix::process::CommandExt;
            let dir = TempDir::new();
            let program = dir.0.join(") Z 1 1 1 1 1 é");
            std::os::unix::fs::symlink("/bin/sh", &program).unwrap();
            let mut child = Command::new(program)
                .args(["-c", "echo up; read line"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap();
            // It has its name once it writes.
            let mut up = [0; 3];
            child.stdout.take().unwrap().read_exact(&mut up).unwrap();
            let name = fs::read(format!("/proc/{}/comm", child.id())).unwrap();
            let seen = (group_runs(child.id()), identity(child.id()).is_some());
            drop(child.stdin.take());
            child.wait().unwrap();
            assert!(String::from_utf8(name).is_err());
            assert_eq!(seen, (true, true));
            assert!(!group_runs(child.id()));
        }

        #[test]
        fn a_server_keeps_its_number_until_what_it_started_has_ended() {
            let dir = TempDir::new();
            let stubborn = "(trap '' TERM; echo up; while :; do sleep 0.05; done) & echo child $!";
            let script = format!("{stubborn}; sleep 0.3; exit 3");
            let server = start(&dir, &script, StopMethod::Terminate(LONG));
            let (own, left) = (server.pid.to_string(), child(&dir));
            assert!(server.wait(LONG));
            let (own_state, left_state) = (state(&own), state(&left));
            server.stop();
            assert!(!left_state.is_empty() && !left_state.starts_with('Z'));
            assert!(
                own_state.starts_with('Z'),
                "another program could have its number: {own_state:?}"
            );
            assert_eq!(state(&own), "", "it was never waited for");
            assert_ended(&left);
        }

        #[test]
        fn a_server_that_leaves_nothing_is_done_at_once() {
            for script in ["exit 0", "exec sleep 600"] {
                let dir = TempDir::new();
                let server = start(&dir, script, StopMethod::Terminate(LONG));
                let begun = Instant::now();
                server.stop();
                assert!(begun.elapsed() < REST_GRACE, "{script}: waited for nothing");
                assert!(server.end.lock().unwrap().all);
            }
        }

        #[test]
        fn how_a_server_ended_is_said_as_the_system_says_it() {
            for script in ["exit 0", "exit 255", "kill -TERM $$", "kill -KILL $$"] {
                let dir = TempDir::new();
                let server = start(&dir, script, StopMethod::Terminate(LONG));
                assert!(server.wait(LONG));
                let status = shell(script).status().unwrap().to_string();
                assert_eq!(server.ended(), Some(status), "{script}");
            }
        }

        #[test]
        fn a_server_that_ends_by_itself_is_noticed() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let method = StopMethod::Terminate(LONG);
            let lock = life.stop_leftover(method).unwrap();
            let server = life
                .start(
                    Launch::new(shell("exit 3"), "/"),
                    method,
                    control(),
                    9,
                    lock,
                )
                .unwrap();
            let (tell, told) = std::sync::mpsc::channel();
            server.watch(move |_, how| tell.send(how).unwrap());
            assert_eq!(told.recv_timeout(LONG).unwrap(), "exit status: 3");
            assert_eq!(server.stop(), "it had ended");
        }

        fn sleep() -> Command {
            let mut command = Command::new("/bin/sleep");
            command.arg("600");
            command
        }

        fn sleeping(life: &Lifecycle) -> Running {
            begin(life, sleep(), StopMethod::Terminate(LONG), control())
        }

        #[test]
        fn a_server_left_by_a_crash_is_stopped_at_the_next_start() {
            let dir = TempDir::new();
            let server = sleeping(&lifecycle(&dir));
            lifecycle(&dir)
                .stop_leftover(StopMethod::Terminate(LONG))
                .unwrap();
            assert!(server.wait(LONG));
            assert!(!dir.0.join("config").join(RECORD_FILE).exists());
        }

        #[test]
        fn a_server_is_noted_whole_by_the_time_its_start_returns() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let server = sleeping(&life);
            let note = noted(&life);
            assert_eq!(note["pid"], server.pid);
            assert_eq!(note["identity"], identity(server.pid).unwrap());
        }

        #[test]
        fn a_server_an_earlier_version_noted_is_stopped() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let method = StopMethod::Terminate(LONG);
            let server = sleeping(&life);
            let was = note_as_before(&life, server.pid);
            assert_eq!(was.contains(':'), cfg!(target_os = "macos"), "{was}");
            // Another start with the same number is not it.
            let other = was.replace(['1', '2'], "3");
            amend(&life, |note| note["identity"] = other.into());
            assert!(life.stop_leftover(method).is_err());
            assert!(server.ended().is_none());

            amend(&life, |note| note["identity"] = was.into());
            life.stop_leftover(method).unwrap();
            assert!(server.wait(LONG));
        }

        #[test]
        fn a_start_script_that_becomes_the_server_is_still_recognised() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let script = "echo script; sleep 0.3; echo server; exec sleep 600";
            let method = StopMethod::Terminate(LONG);
            let server = begin(&life, shell(script), method, control());
            // The app dies while the script is still running.
            wait_for(&dir, "server");
            thread::sleep(Duration::from_millis(200));
            life.stop_leftover(method).unwrap();
            assert!(server.wait(LONG), "it was left running");
        }

        #[test]
        fn a_start_the_app_did_not_live_to_record_is_not_doubled() {
            let dir = TempDir::new();
            let method = StopMethod::Terminate(LONG);
            // It never listens, as one that is still getting ready.
            let server = sleeping(&lifecycle(&dir));
            // As earlier versions of the shell noted a start at first.
            amend(&lifecycle(&dir), |note| {
                note["pid"] = 0.into();
                note["identity"] = "".into();
            });
            for _ in 0..2 {
                let why = lifecycle(&dir).stop_leftover(method).err().unwrap();
                assert!(
                    why.contains("on port 9.") && why.contains("quit sleep in"),
                    "{why}"
                );
            }
            assert!(server.ended().is_none());

            // By the name the app gives it.
            let other = TempDir::new();
            let life = lifecycle(&other);
            let mut launch = Launch::new(sleep(), "/");
            launch.program = Some("beam.smp".into());
            let lock = life.stop_leftover(method).unwrap();
            let named = Running(life.start(launch, method, control(), 9, lock).unwrap());
            named.watch(|_, _| {});
            amend(&life, |note| note["pid"] = 0.into());
            let why = life.stop_leftover(method).err().unwrap();
            assert!(why.contains("quit beam.smp in"), "{why}");

            // Without the note either.
            fs::remove_file(dir.0.join("config").join(RECORD_FILE)).unwrap();
            let why = lifecycle(&dir).stop_leftover(method).err().unwrap();
            assert_eq!(why, "The local server from an earlier run is still running. Wait a few seconds and press Retry. If this stays, restart the computer.");

            // Once it is gone, the start goes on.
            server.stop();
            assert!(lifecycle(&dir).stop_leftover(method).is_ok());
        }

        #[test]
        fn another_program_on_the_port_does_not_stop_a_start() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let method = StopMethod::Terminate(LONG);
            let other = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = other.local_addr().unwrap().port();
            let lock = life.stop_leftover(method).unwrap();
            let server = life
                .start(Launch::new(sleep(), "/"), method, control(), port, lock)
                .unwrap();
            server.watch(|_, _| {});
            server.stop();
            assert!(answers(port));
            assert!(life.stop_leftover(method).is_ok());
        }

        #[test]
        fn a_start_that_fails_leaves_no_note() {
            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let method = StopMethod::Terminate(LONG);
            let lock = life.stop_leftover(method).unwrap();
            let command = Command::new(dir.0.join("not there"));
            assert!(life
                .start(Launch::new(command, "/"), method, control(), 9, lock)
                .is_err());
            assert!(!life.record_path().exists());
            assert!(life.stop_leftover(method).is_ok());
        }

        #[test]
        fn a_leftover_whose_input_closed_gets_its_time() {
            for recorded in [true, false] {
                let dir = TempDir::new();
                let life = lifecycle(&dir);
                let method = StopMethod::CloseInput(LONG);
                let script = "cat; sleep 1.5; echo saved";
                let server = begin(&life, shell(script), method, control());
                if !recorded {
                    life.forget();
                }
                // The app dies.
                drop(server.input.lock().unwrap().take());
                life.stop_leftover(method).unwrap();
                assert!(log(&dir).contains("saved"), "it was ended too early");
            }
        }

        #[test]
        fn a_step_left_by_a_crash_is_stopped_whatever_the_servers_way_is() {
            let request = StopMethod::Request {
                path: "/stop?token=",
                timeout: LONG,
            };
            for method in [StopMethod::CloseInput(LONG), request] {
                let dir = TempDir::new();
                let life = lifecycle(&dir);
                let script =
                    "trap 'echo asked; exit 0' TERM; echo up; while :; do sleep 0.05; done";
                let step = Preparation::new(shell(script), LONG);
                let lock = life.stop_leftover(method).unwrap();
                let step = Running(
                    life.start_preparation(step, LONG, control(), 9, lock)
                        .unwrap(),
                );
                step.watch(|_, _| {});
                wait_for(&dir, "up");
                let begun = Instant::now();
                assert!(life.stop_leftover(method).is_ok());
                assert!(begun.elapsed() < LONG);
                assert!(step.wait(LONG));
                wait_for(&dir, "asked");
                wait_for(&dir, "the preparation step from an earlier run");
                life.stop_in_background(Arc::clone(&step));
                assert!(life.wait_idle(LONG));
                assert!(log(&dir).contains("the preparation step is stopped"));
            }
        }

        #[test]
        fn a_second_copy_of_the_app_does_not_get_the_data_folder() {
            let dir = TempDir::new();
            let first = lifecycle(&dir);
            first.claim().unwrap();
            first.claim().unwrap();
            let why = lifecycle(&dir).claim().unwrap_err();
            assert!(why.contains("already open"), "{why}");
            drop(first);
            lifecycle(&dir).claim().unwrap();
        }

        #[test]
        fn a_process_is_known_by_its_start_and_only_if_it_leads_its_group() {
            // No output of the test's, which it would hold open.
            let mut same_group = sleep()
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let found = identity(same_group.id());
            same_group.kill().unwrap();
            same_group.wait().unwrap();
            assert_eq!(found, None);
            assert_eq!(identity(same_group.id()), None);

            let dir = TempDir::new();
            let life = lifecycle(&dir);
            let first = sleeping(&life);
            // Linux says when to a hundredth of a second.
            thread::sleep(Duration::from_millis(50));
            let second = sleeping(&lifecycle(&TempDir::new()));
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
                assert!(life
                    .stop_leftover(StopMethod::Terminate(Duration::ZERO))
                    .is_err());
            }
            fs::write(&path, "not json").unwrap();
            assert!(life
                .stop_leftover(StopMethod::Terminate(Duration::ZERO))
                .is_err());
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
            life.stop_in_background(server.clone());
            assert!(life.wait_idle(LONG));
            assert!(server.ended().is_some());
            assert!(!dir.0.join("config").join(RECORD_FILE).exists());
        }
    }
}
