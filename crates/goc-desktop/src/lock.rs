//! A lock that a process holds for as long as it lives, however it ends. The
//! system lets go of it, so it never says that something runs which does not.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::{Duration, Instant};

pub(crate) struct Lock(File);

impl Lock {
    /// `None` if another still has it after `wait`. A program that is just
    /// being started can hold a copy for a moment, so never wait for nothing.
    pub fn take(path: &Path, wait: Duration) -> Result<Option<Self>, String> {
        let deadline = Instant::now() + wait.max(Duration::from_secs(1));
        loop {
            match try_take(path) {
                Ok(Some(file)) => return Ok(Some(Self(file))),
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
                Ok(None) => return Ok(None),
                Err(e) => return Err(format!("Could not lock {}: {e}.", path.display())),
            }
        }
    }

    /// Starts `command` and leaves the lock with it, and with everything it
    /// starts that does not close it: held until the last of them is gone.
    /// `made` is told its number before it runs: the new process waits for that,
    /// and ends if this app does first. `spawn` returns only once the program
    /// runs, so another thread does the telling.
    #[cfg(unix)]
    pub fn spawn(self, command: &mut Command, made: impl FnOnce(u32) + Send) -> io::Result<Child> {
        use std::io::{pipe, Read, Write};
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let (mut number, tell) = pipe()?;
        let (wait, mut go) = pipe()?;
        let [lock, tell_fd, wait_fd, go_fd] = [
            self.0.as_raw_fd(),
            tell.as_raw_fd(),
            wait.as_raw_fd(),
            go.as_raw_fd(),
        ];
        // In the new process only, so nothing else started now gets the lock.
        let hold = move || {
            // SAFETY: these may be called between fork and exec, and all four
            // files are open until the process is started. This one's copy of
            // `go` is closed first, or it would wait for itself.
            let told = unsafe {
                libc::close(go_fd);
                let pid = libc::getpid().to_ne_bytes();
                let mut told = 0_u8;
                libc::write(tell_fd, pid.as_ptr().cast(), pid.len()) == pid.len() as isize
                    && loop {
                        match libc::read(wait_fd, (&raw mut told).cast(), 1) {
                            -1 if *errno() == libc::EINTR => {}
                            n => break n == 1,
                        }
                    }
            };
            if !told {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            // SAFETY: as above.
            match unsafe { libc::fcntl(lock, libc::F_SETFD, 0) } {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            }
        };
        // SAFETY: `hold` only makes calls that are allowed there.
        unsafe { command.pre_exec(hold) };
        thread::scope(|scope| {
            scope.spawn(move || {
                let mut pid = [0; 4];
                // Nothing comes if the process could not be made.
                if number.read_exact(&mut pid).is_ok() {
                    made(u32::from_ne_bytes(pid));
                    let _ = go.write_all(&[1]);
                }
            });
            let child = command.spawn();
            drop(tell);
            child
        })
    }

    /// The program is made without being run, given a handle of its own, and
    /// then run. The app's handle is never one that others can inherit, so
    /// nothing else that is started in this moment gets it. `made` is told its
    /// number before it runs.
    #[cfg(windows)]
    pub fn spawn(self, command: &mut Command, made: impl FnOnce(u32) + Send) -> io::Result<Child> {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        self.give_and_run(&child, made).inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;
        Ok(child)
    }

    #[cfg(windows)]
    fn give_and_run(&self, child: &Child, made: impl FnOnce(u32) + Send) -> io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::ChildExt;
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, ResumeThread};
        // First of all: if this app dies before it, what is left has never run
        // and has no lock.
        made(child.id());
        // What the program starts gets it too, so it can inherit there.
        let inherit = 1;
        let mut theirs = std::ptr::null_mut();
        // SAFETY: all three handles are open, and `theirs` is written to only.
        // It is a handle of the program's, not of this app's, to close.
        let given = unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.0.as_raw_handle(),
                child.as_raw_handle(),
                &mut theirs,
                0,
                inherit,
                DUPLICATE_SAME_ACCESS,
            )
        };
        // SAFETY: the handle of the thread is open for as long as `child` is.
        if given == 0
            || unsafe { ResumeThread(child.main_thread_handle().as_raw_handle()) } == u32::MAX
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
use libc::__errno_location as errno;
#[cfg(target_os = "macos")]
use libc::__error as errno;

#[cfg(unix)]
fn try_take(path: &Path) -> io::Result<Option<File>> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// A lock on a file is not inherited on Windows, but an open file is, and one
/// opened like this cannot be opened again until the last handle is closed.
#[cfg(windows)]
fn try_take(path: &Path) -> io::Result<Option<File>> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    let opened = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .share_mode(0)
        .open(path);
    match opened {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::TempDir;
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A program that would run for minutes.
    fn waiting() -> Command {
        let mut command = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "600", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("/bin/sleep");
            c.arg("600");
            c
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    #[test]
    fn one_at_a_time_has_it_and_a_program_keeps_it_until_it_ends() {
        let dir = TempDir::new();
        let path = dir.0.join("a.lock");
        let take = || Lock::take(&path, Duration::ZERO).unwrap();
        let first = take().unwrap();
        assert!(take().is_none());
        drop(first);
        let lock = take().unwrap();

        let mut program = lock.spawn(&mut waiting(), |_| {}).unwrap();
        let held = take().is_none();
        program.kill().unwrap();
        program.wait().unwrap();
        assert!(held, "the program did not get it");
        assert!(take().is_some());
    }

    #[test]
    fn its_number_is_told_while_nobody_else_can_have_the_lock() {
        let dir = TempDir::new();
        let path = dir.0.join("a.lock");
        let lock = Lock::take(&path, Duration::ZERO).unwrap().unwrap();
        let mut told = None;
        let made = |pid| told = Some((pid, try_take(&path).unwrap().is_none()));
        let mut program = lock.spawn(&mut waiting(), made).unwrap();
        program.kill().unwrap();
        program.wait().unwrap();
        assert_eq!(told, Some((program.id(), true)));
    }

    /// A program that makes the folder `ran` here.
    fn running(dir: &TempDir) -> Command {
        let (shell, args) = if cfg!(windows) {
            ("cmd", vec!["/d", "/c", "mkdir ran"])
        } else {
            ("/bin/sh", vec!["-c", "mkdir ran"])
        };
        let mut command = Command::new(shell);
        command.args(args).current_dir(&dir.0);
        command
    }

    #[cfg(unix)]
    #[test]
    fn it_never_runs_if_this_app_ends_before_it_is_told_the_number() {
        let dir = TempDir::new();
        let path = dir.0.join("a.lock");
        let lock = Lock::take(&path, Duration::ZERO).unwrap().unwrap();
        // The system closes the app's files as this does.
        let started =
            std::panic::catch_unwind(|| lock.spawn(&mut running(&dir), |_| panic!("on purpose")));
        assert!(started.is_err());
        assert!(Lock::take(&path, Duration::ZERO).unwrap().is_some());
        assert!(!dir.0.join("ran").exists());
    }

    #[test]
    fn its_number_is_told_before_it_runs() {
        let dir = TempDir::new();
        let lock = Lock::take(&dir.0.join("a.lock"), Duration::ZERO);
        let ran = dir.0.join("ran");
        let mut command = running(&dir);
        let mut early = None;
        let made = |_| {
            // More than it needs. On macOS and Linux it has a copy of every
            // open file for so long, also of the other tests' locks.
            thread::sleep(Duration::from_millis(if cfg!(windows) {
                3000
            } else {
                300
            }));
            early = Some(ran.exists());
        };
        let mut program = lock.unwrap().unwrap().spawn(&mut command, made).unwrap();
        program.wait().unwrap();
        assert_eq!(early, Some(false));
        assert!(ran.exists(), "it never ran");
    }

    #[test]
    fn a_program_started_in_the_same_moment_does_not_get_it() {
        let dir = TempDir::new();
        let path = dir.0.join("a.lock");
        for round in 0..10 {
            let lock = Lock::take(&path, Duration::ZERO).unwrap().unwrap();
            let done = AtomicBool::new(false);
            let (mut program, others) = thread::scope(|scope| {
                let others = scope.spawn(|| {
                    let mut others = vec![waiting().spawn().unwrap()];
                    // A Mac allows a person no more than a few thousand.
                    while !done.load(Ordering::SeqCst) && others.len() < 200 {
                        others.push(waiting().spawn().unwrap());
                    }
                    others
                });
                let program = lock.spawn(&mut waiting(), |_| {});
                done.store(true, Ordering::SeqCst);
                (program.unwrap(), others.join().unwrap())
            });
            program.kill().unwrap();
            program.wait().unwrap();
            let free = Lock::take(&path, Duration::ZERO).unwrap().is_some();
            let count = others.len();
            for mut other in others {
                let _ = other.kill();
                let _ = other.wait();
            }
            assert!(free, "round {round}: one of {count} others has it");
        }
    }

    #[test]
    fn a_folder_that_is_not_there_is_an_error() {
        let dir = TempDir::new();
        assert!(Lock::take(&dir.0.join("no/a.lock"), Duration::ZERO).is_err());
    }
}
