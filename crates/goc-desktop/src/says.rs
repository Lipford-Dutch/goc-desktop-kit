//! What the step before the server has to say for itself when it fails.

use crate::files::random_hex;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};

/// The environment variable with the path of the file the step writes to.
pub const STEP_SAYS: &str = "GOC_STEP_SAYS";
/// How a run's folder in the data folder starts. Each run has its own, so an old
/// one that is still ending cannot take away a new one's file, and one that a
/// step locked is not in the way.
const FOLDER: &str = "step-says-";
const MAX_CHARS: usize = 300;

/// An empty file for one run of the step. The shell makes it and keeps it open,
/// and later reads that open file, not whatever is at its path by then. So a
/// file that was there before, a link, or another file put in its place is
/// never read.
pub struct Says {
    folder: PathBuf,
    path: PathBuf,
    file: File,
}

impl Says {
    pub fn new(data_dir: &Path) -> io::Result<Self> {
        remove_old(data_dir);
        let folder = data_dir.join(format!("{FOLDER}{}", random_hex(8)));
        #[allow(unused_mut)]
        let mut builder = DirBuilder::new();
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            builder.mode(0o700);
            options.mode(0o600);
        }
        builder.create(&folder)?;
        let path = folder.join("sentence");
        let file = options.open(&path)?;
        Ok(Self { folder, path, file })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The sentence as the app wrote it, `None` if it wrote nothing, or why it
    /// cannot be shown.
    pub fn read(mut self) -> Result<Option<String>, &'static str> {
        const UNREADABLE: &str = "it cannot be read";
        // A character is 4 bytes at most, and a line may end in two more.
        let limit = MAX_CHARS * 4 + 2;
        let mut bytes = Vec::new();
        self.file.rewind().map_err(|_| UNREADABLE)?;
        let mut file = (&self.file).take(limit as u64 + 1);
        file.read_to_end(&mut bytes).map_err(|_| UNREADABLE)?;
        if bytes.len() > limit {
            return Err("it is too long");
        }
        let text = String::from_utf8(bytes).map_err(|_| "it is not UTF-8")?;
        // What ends the line is not part of it.
        let line = text.strip_suffix('\n').unwrap_or(&text);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.chars().all(is_unseen) {
            Ok(None)
        } else if line.chars().count() > MAX_CHARS {
            Err("it is too long")
        } else if !line.chars().all(is_plain) {
            Err("it is not one plain line")
        } else {
            Ok(Some(line.into()))
        }
    }
}

impl Drop for Says {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// What a crash left behind. A link is removed, not followed, and what cannot be
/// removed stays.
fn remove_old(data_dir: &Path) {
    for entry in fs::read_dir(data_dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(FOLDER) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// A space, or a character that draws nothing at all.
fn is_unseen(c: char) -> bool {
    c.is_whitespace()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}' | '\u{ffa0}' | '\u{e0000}'..='\u{e0fff}')
}

/// Not a control character, another kind of line end, or one of those that
/// make text read in another order than it is written.
fn is_plain(c: char) -> bool {
    !c.is_control() && !matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::TempDir;

    fn said(bytes: &[u8]) -> Result<Option<String>, &'static str> {
        let dir = TempDir::new();
        let says = Says::new(&dir.0).unwrap();
        fs::write(says.path(), bytes).unwrap();
        let read = says.read();
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
        read
    }

    #[test]
    fn one_plain_line_is_taken_as_it_is_and_anything_else_not_at_all() {
        for text in ["Close it, then Retry.", "  <b>a</b> & “b” ", "データ"] {
            for end in ["", "\n", "\r\n"] {
                let read = said(format!("{text}{end}").as_bytes());
                assert_eq!(read, Ok(Some(text.into())));
            }
        }
        for longest in ["a".repeat(300), "🙂".repeat(300)] {
            let read = said(format!("{longest}\r\n").as_bytes());
            assert_eq!(read, Ok(Some(longest)));
        }

        for nothing in [
            "",
            "\n",
            " \r\n",
            "\u{200b}\u{200b}",
            "\u{feff}\n",
            "\u{2060} \u{ad}\u{3164}",
        ] {
            assert_eq!(said(nothing.as_bytes()), Ok(None));
        }
        for long in ["a".repeat(301), "é".repeat(301), "a".repeat(1_000_000)] {
            assert_eq!(said(long.as_bytes()), Err("it is too long"));
        }
        for text in [
            "one\ntwo",
            "one\n\n",
            "\none",
            "a\tb",
            "a\u{1b}[31m",
            "a\0",
            "a\u{85}b",
            "a\u{2028}b",
            "a\u{202e}b",
            "a\u{2066}b",
        ] {
            assert_eq!(said(text.as_bytes()), Err("it is not one plain line"));
        }
        assert_eq!(said(b"caf\xe9"), Err("it is not UTF-8"));
    }

    fn folders(dir: &TempDir) -> usize {
        fs::read_dir(&dir.0).unwrap().count()
    }

    #[test]
    fn every_run_has_a_new_empty_file() {
        let dir = TempDir::new();
        let left = dir.0.join("step-says-left");
        fs::create_dir(&left).unwrap();
        fs::write(left.join("sentence"), "from before").unwrap();
        let first = Says::new(&dir.0).unwrap();
        let path = first.path().to_owned();
        assert_eq!(folders(&dir), 1);
        assert_eq!(first.read(), Ok(None));
        assert_ne!(Says::new(&dir.0).unwrap().path(), path);
        assert_eq!(folders(&dir), 0);
    }

    #[test]
    fn an_old_run_that_ends_late_leaves_a_new_ones_file_alone() {
        let dir = TempDir::new();
        let old = Says::new(&dir.0).unwrap();
        let new = Says::new(&dir.0).unwrap();
        drop(old);
        fs::write(new.path(), "Still here.").unwrap();
        assert_eq!(new.read(), Ok(Some("Still here.".into())));
        assert_eq!(folders(&dir), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_a_step_locked_is_not_in_the_way() {
        use std::os::unix::fs::PermissionsExt;
        let lock = |p: &Path, mode| {
            fs::set_permissions(p, fs::Permissions::from_mode(mode)).unwrap();
        };
        let dir = TempDir::new();
        let locked = Says::new(&dir.0).unwrap();
        let folder = locked.folder.clone();
        lock(&folder, 0);
        drop(locked);
        assert!(folder.exists());
        let says = Says::new(&dir.0).unwrap();
        fs::write(says.path(), "Heard.").unwrap();
        assert_eq!(says.read(), Ok(Some("Heard.".into())));
        lock(&folder, 0o700);
    }

    #[test]
    fn another_file_in_its_place_is_not_read() {
        let dir = TempDir::new();
        let says = Says::new(&dir.0).unwrap();
        let other = dir.0.join("other");
        fs::write(&other, "something else").unwrap();
        fs::rename(&other, says.path()).unwrap();
        assert_eq!(fs::read_to_string(says.path()).unwrap(), "something else");
        assert_eq!(says.read(), Ok(None));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_followed_and_only_the_owner_may_look() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = TempDir::new();
        let secret = dir.0.join("secret");
        fs::create_dir(&secret).unwrap();
        fs::write(secret.join("key"), "a secret").unwrap();

        // In place of a folder, before the step.
        let link = dir.0.join("step-says-link");
        symlink(&secret, &link).unwrap();
        let says = Says::new(&dir.0).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert_eq!(mode(&says.folder), 0o700);
        assert_eq!(mode(says.path()), 0o600);

        // In place of the file, after it.
        fs::remove_file(says.path()).unwrap();
        symlink(secret.join("key"), says.path()).unwrap();
        assert_eq!(says.read(), Ok(None));
        assert_eq!(fs::read_to_string(secret.join("key")).unwrap(), "a secret");
    }
}
