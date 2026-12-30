//! What a failed download left at its name.
//!
//! The shell never deletes it. Another program may have put a file there, and
//! one that writes over the part in place cannot be told from the web view.

use std::io::ErrorKind;
use std::path::Path;
use std::thread;
use std::time::Duration;

/// What became of it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    /// Nothing is there.
    None,
    Trashed,
    /// Something is there. It may be the part, or another program's file.
    Left,
}

/// Which file it is, whatever its name. Its number alone is given to another
/// one, on some file systems, once it is gone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileId {
    volume: u64,
    number: u64,
    born: Option<std::time::SystemTime>,
}

/// None if there is no ordinary file. A link is not followed.
#[cfg(unix)]
pub fn id_of(file: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    let found = file.symlink_metadata().ok().filter(|f| f.is_file())?;
    Some(FileId {
        volume: found.dev(),
        number: found.ino(),
        born: found.created().ok(),
    })
}

/// Not needed: Windows has nothing moved.
#[cfg(windows)]
pub fn id_of(_: &Path) -> Option<FileId> {
    None
}

/// Moves what is at `file` to the Trash with `trash` if it is `own`, the first file
/// that came there after the web view was given the name. That is the web view's,
/// but for a moment in which another program can be faster. Anything else is not
/// touched.
pub fn clear(file: &Path, own: Option<FileId>, trash: impl Fn(&Path) -> bool) -> Part {
    let gone = || {
        let there = file.symlink_metadata();
        there.is_err_and(|e| e.kind() == ErrorKind::NotFound)
    };
    // The web view may take a moment to remove it itself.
    for _ in 0..10 {
        if gone() {
            return Part::None;
        }
        if own.is_some() && id_of(file) == own {
            // Only once: the Trash can take half a minute to say no, too.
            return match trash(file) {
                true => Part::Trashed,
                false if gone() => Part::None,
                false => Part::Left,
            };
        }
        thread::sleep(Duration::from_millis(100));
    }
    Part::Left
}

/// Nothing is deleted if there is no Trash for it, as on a network drive.
#[cfg(target_os = "macos")]
pub fn to_trash(file: &Path) -> bool {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let Some(file) = file.to_str() else {
        return false;
    };
    let url = NSURL::fileURLWithPath(&NSString::from_str(file));
    let files = NSFileManager::defaultManager();
    files
        .trashItemAtURL_resultingItemURL_error(&url, None)
        .is_ok()
}

/// Windows has a way that can delete for good when the Recycle Bin is no use, and
/// on Linux WebKit removes the part.
#[cfg(not(target_os = "macos"))]
pub fn to_trash(_: &Path) -> bool {
    false
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::files::tests::TempDir;
    use std::fs;

    fn text(file: &Path) -> String {
        fs::read_to_string(file).unwrap()
    }

    #[test]
    fn only_the_file_the_web_view_made_is_moved() {
        let dir = TempDir::new();
        let (file, trash) = (dir.0.join("x.csv"), dir.0.join("trash"));
        let to_trash = |file: &Path| fs::rename(file, &trash).is_ok();

        fs::write(&file, "a pa").unwrap();
        let own = id_of(&file);
        assert!(own.is_some());
        assert_eq!(clear(&file, own, to_trash), Part::Trashed);
        assert_eq!(text(&trash), "a pa");
        assert_eq!(clear(&file, own, to_trash), Part::None);

        // The part was moved away, and another program saved its own there.
        fs::write(&file, "another's").unwrap();
        assert_eq!(clear(&file, own, to_trash), Part::Left);
        assert_eq!(text(&file), "another's");
        // It is not known which file it was.
        assert_eq!(clear(&file, None, to_trash), Part::Left);
        assert_eq!(
            (text(&file), text(&trash)),
            ("another's".into(), "a pa".into())
        );

        // Written over in place it is the same file, so it is only moved.
        let own = id_of(&file);
        fs::write(&file, "written over").unwrap();
        assert_eq!(clear(&file, own, to_trash), Part::Trashed);
        assert_eq!(text(&trash), "written over");
    }

    #[test]
    fn what_cannot_be_moved_and_what_is_no_file_stays() {
        let dir = TempDir::new();
        let file = dir.0.join("x.csv");
        fs::write(&file, "a pa").unwrap();
        let own = id_of(&file);
        let asked = std::cell::Cell::new(0);
        let refuses = |_: &Path| {
            asked.set(asked.get() + 1);
            false
        };
        assert_eq!(clear(&file, own, refuses), Part::Left);
        assert_eq!((asked.get(), text(&file)), (1, "a pa".into()));
        fs::rename(&file, dir.0.join("elsewhere")).unwrap();
        // A link to the part is not the part.
        std::os::unix::fs::symlink(dir.0.join("elsewhere"), &file).unwrap();
        assert_eq!(clear(&file, own, |_| panic!("moved")), Part::Left);
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert_eq!(clear(&file, own, |_| panic!("moved")), Part::Left);
    }
}
