//! The files the installer put beside the app.

use std::path::{Path, PathBuf};

/// Where the files under `bundle.resources` are. The disk image, NSIS, deb and
/// AppImage all keep their paths, and a build copies them next to the program
/// it makes for development, so one folder is all there is to look in.
#[derive(Debug, PartialEq, Eq)]
pub struct Resources {
    pub dir: PathBuf,
    /// Why Tauri would not say, when this folder had to be worked out.
    tauri_error: Option<String>,
}

impl Resources {
    /// `tauri` is what Tauri says. On macOS it refuses when the app was opened
    /// by a path with a symlink in it; `mac_exe`, the program's own real path,
    /// then says where the bundle is.
    pub(crate) fn find(
        tauri: Result<PathBuf, String>,
        mac_exe: Option<&Path>,
    ) -> Result<Self, String> {
        let error = match tauri {
            Ok(dir) => {
                return Ok(Self {
                    dir,
                    tauri_error: None,
                })
            }
            Err(e) => e,
        };
        match mac_exe
            .and_then(Path::parent)
            .filter(|dir| dir.ends_with("Contents/MacOS"))
            .and_then(Path::parent)
        {
            Some(contents) => Ok(Self {
                dir: contents.join("Resources"),
                tauri_error: Some(error),
            }),
            None => Err(format!("Could not find the app's own files: {error}.")),
        }
    }

    /// A file by the path `bundle.resources` gives it, such as
    /// `resources/bin/server`.
    pub fn file(&self, path: &str) -> Result<PathBuf, String> {
        let file = self.dir.join(path);
        if file.is_file() {
            return Ok(file);
        }
        let why = self
            .tauri_error
            .as_ref()
            .map(|e| format!(" ({e})"))
            .unwrap_or_default();
        Err(format!(
            "The app is missing {}{why}. Install it again.",
            file.display()
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::tests::TempDir;
    use std::fs;

    const SERVER: &str = "resources/bin/server";

    #[cfg(unix)]
    #[test]
    fn a_mac_app_opened_through_a_symlink_finds_its_files() {
        let dir = TempDir::new();
        let bundle = dir.0.join("Real.app");
        let link = dir.0.join("linked.app");
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/MacOS/app"), "").unwrap();
        std::os::unix::fs::symlink(&bundle, &link).unwrap();
        // As `run` resolves it.
        let exe = link.join("Contents/MacOS/app").canonicalize().unwrap();
        let found = Resources::find(Err("symlink in path".into()), Some(&exe)).unwrap();

        let missing = found.file(SERVER).unwrap_err();
        assert!(missing.contains("symlink in path"), "{missing}");

        let server = bundle.join("Contents/Resources").join(SERVER);
        fs::create_dir_all(server.parent().unwrap()).unwrap();
        fs::write(&server, "").unwrap();
        assert_eq!(found.file(SERVER), Ok(server.canonicalize().unwrap()));
    }

    #[test]
    fn what_tauri_says_is_used_and_nowhere_else_is_searched() {
        let dir = TempDir::new();
        let exe = Path::new("/Other.app/Contents/MacOS/app");
        let found = Resources::find(Ok(dir.0.clone()), Some(exe)).unwrap();
        assert_eq!(found.dir, dir.0);
        // Neither of the places older versions also looked in counts.
        for old in ["bin/server", "server"] {
            let old = dir.0.join(old);
            fs::create_dir_all(old.parent().unwrap()).unwrap();
            fs::write(old, "").unwrap();
        }
        assert!(found.file(SERVER).is_err());
    }

    #[test]
    fn a_program_outside_a_bundle_gives_tauris_own_error() {
        for exe in [None, Some(Path::new("/usr/bin/app"))] {
            let error = Resources::find(Err("no such thing".into()), exe).unwrap_err();
            assert!(error.contains("no such thing"), "{error}");
        }
    }
}
