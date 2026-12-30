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
    #[cfg(unix)]
    pub fn spawn(self, command: &mut Command) -> io::Result<Child> {
        use std::os::fd::AsRawFd;
        use std::os::unix::process::CommandExt;
        let fd = self.0.as_raw_fd();
        // In the new process only, so nothing else started now gets it.
        let keep = move || match unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        };
        // SAFETY: fcntl may be called between fork and exec, and `self` keeps
        // the file open until the process is started.
        unsafe { command.pre_exec(keep) };
        command.spawn()
    }

    /// Another program started in this same moment gets it too; the only ones
    /// the shell starts are short.
    #[cfg(windows)]
    pub fn spawn(self, command: &mut Command) -> io::Result<Child> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        // SAFETY: the handle is open for as long as `self` is.
        let done = unsafe {
            SetHandleInformation(
                self.0.as_raw_handle(),
                HANDLE_FLAG_INHERIT,
                HANDLE_FLAG_INHERIT,
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        command.spawn()
    }
}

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

        let mut program = lock.spawn(&mut waiting()).unwrap();
        let held = take().is_none();
        program.kill().unwrap();
        program.wait().unwrap();
        assert!(held, "the program did not get it");
        assert!(take().is_some());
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
                    while !done.load(Ordering::SeqCst) {
                        others.push(waiting().spawn().unwrap());
                    }
                    others
                });
                let program = lock.spawn(&mut waiting());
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
