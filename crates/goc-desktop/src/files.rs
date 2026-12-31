//! Files only their owner can read, and the system's own programs.

use rand::RngCore;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `n` random bytes as lowercase hex.
pub fn random_hex(n: usize) -> String {
    let mut bytes = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Replaces `path` in one step, readable by its owner only from the start.
/// The new file is written under a name of its own, so nothing already in the
/// folder is written through, and it is removed again if anything fails.
pub fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_whole(path, contents, File::sync_all)
}

/// The same for what means nothing after the system has gone down, so without
/// the wait until the disk has it.
pub(crate) fn note_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_whole(path, contents, |_| Ok(()))
}

fn write_whole(
    path: &Path,
    contents: &[u8],
    settle: impl FnOnce(&File) -> io::Result<()>,
) -> io::Result<()> {
    let tmp = path.with_extension(random_hex(8));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    let written = file.write_all(contents).and_then(|()| settle(&file));
    drop(file);
    let saved = written.and_then(|()| fs::rename(&tmp, path));
    if saved.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    saved
}

/// Creates `dir`, or tightens it, so only its owner can read it. Permissions
/// are only ever taken away.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir)?.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            fs::set_permissions(dir, fs::Permissions::from_mode(mode & 0o700))?;
        }
    }
    Ok(())
}

/// The full path of a program that comes with the system. Never looked up in
/// `PATH`, where another program could answer to the name.
pub fn system_program(name: &str) -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from);
    program_candidates(std::env::consts::OS, name, root.as_deref())
        .into_iter()
        .find(|p| p.is_file())
}

fn program_candidates(os: &str, name: &str, system_root: Option<&Path>) -> Vec<PathBuf> {
    if os == "windows" {
        let Some(root) = system_root.filter(|r| r.is_absolute()) else {
            return Vec::new();
        };
        let system32 = root.join("System32");
        return match name {
            "taskkill" | "rundll32" => vec![system32.join(format!("{name}.exe"))],
            "powershell" => vec![system32
                .join("WindowsPowerShell")
                .join("v1.0")
                .join("powershell.exe")],
            "explorer" => vec![root.join("explorer.exe")],
            _ => Vec::new(),
        };
    }
    let paths: &[&str] = match (os, name) {
        ("macos", "open") => &["/usr/bin/open"],
        ("macos", "kill") => &["/bin/kill"],
        ("macos", "ps") => &["/bin/ps"],
        ("linux", "xdg-open") => &["/usr/bin/xdg-open", "/bin/xdg-open"],
        ("linux", "kill") => &["/usr/bin/kill", "/bin/kill"],
        _ => &[],
    };
    paths.iter().map(PathBuf::from).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Waits for `done`. A port, for one, may stay open a moment after its
    /// listener has gone, while other tests start processes.
    pub fn soon(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "not in time: {what}");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A new folder that is removed when the test ends.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("goc-desktop-{}", random_hex(8)));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_failed_write_leaves_the_old_file_and_nothing_else() {
        let dir = TempDir::new();
        let path = dir.0.join("settings.json");
        // A folder in the file's place makes the last step fail.
        fs::create_dir_all(path.join("keep")).unwrap();
        assert!(write_private(&path, b"new").is_err());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        assert!(path.join("keep").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn written_files_and_folders_are_for_their_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = TempDir::new();
        let path = dir.0.join("settings.json");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"new").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(mode(&path), 0o600);

        let data = dir.0.join("data");
        fs::create_dir(&data).unwrap();
        fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
        create_private_dir(&data).unwrap();
        assert_eq!(mode(&data), 0o700);
        // Only ever tightened.
        fs::set_permissions(&data, fs::Permissions::from_mode(0o555)).unwrap();
        create_private_dir(&data).unwrap();
        assert_eq!(mode(&data), 0o500);
    }

    #[test]
    fn system_programs_have_full_paths_and_unknown_ones_none() {
        for (os, name, first) in [
            ("macos", "open", "/usr/bin/open"),
            ("macos", "ps", "/bin/ps"),
            ("linux", "xdg-open", "/usr/bin/xdg-open"),
        ] {
            assert_eq!(program_candidates(os, name, None)[0], Path::new(first));
        }
        assert!(program_candidates("linux", "curl", None).is_empty());
        assert!(program_candidates("windows", "taskkill", None).is_empty());
        assert!(program_candidates("windows", "taskkill", Some(Path::new("relative"))).is_empty());
    }
}
