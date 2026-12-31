//! The desktop shell shared by the Lipford-Dutch apps.
//!
//! An app gives [`run`] its [`Shell`]: its name and look, where its files are,
//! and how its bundled server starts and stops. The shell does the rest: one
//! window, the list of saved servers, the launcher page, and the rules for
//! which addresses the window may show.
//!
//! The app's `tauri.conf.json` keeps its identifier, icons and window, with
//! `"create": false` on a window labelled `main`, `"withGlobalTauri": true`
//! and no `frontendDist`. Its capability grants `core:default` and
//! `goc-desktop:default` to local pages only.

mod app;
mod downloads;
mod files;
mod launcher;
mod lock;
#[cfg(target_os = "macos")]
mod mac_questions;
mod menu;
mod navigation;
mod origin;
#[cfg(any(target_os = "macos", test))]
mod questions;
mod resources;
mod says;
mod server;
mod store;
#[cfg(any(windows, test))]
mod tries;
#[cfg(windows)]
mod win_downloads;

#[cfg(feature = "smoke")]
pub use downloads::smoke;
pub use files::{create_private_dir, random_hex, write_private};
pub use launcher::Look;
#[cfg(all(feature = "smoke", target_os = "macos"))]
pub use mac_questions::watch;
pub use menu::{Action, Answers, Desktop, Field, FieldKind, Form, MenuItem, OnSubmit};
pub use navigation::OutsideLinks;
pub use origin::HttpPolicy;
pub use resources::Resources;
pub use says::STEP_SAYS;
pub use server::{Control, Launch, LocalServer, PortFile, Preparation, StartContext, StopMethod};

/// Everything the shell needs to know about an app. [`Shell::new`] takes what
/// every app must say; the other fields start at the safe choice.
pub struct Shell {
    pub look: Look,
    pub http: HttpPolicy,
    pub links: OutsideLinks,
    pub port_file: PortFile,
    /// In the data folder; it may be in a folder of its own there.
    pub log_file: &'static str,
    pub server: Box<dyn LocalServer>,
    /// Items of the app's own in the menu.
    pub menu: Vec<MenuItem>,
    /// For what only this app has: plugins and commands of its own.
    pub extend: fn(tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry>,
}

impl Shell {
    /// Plain http only for this computer, and links to other sites in the
    /// browser.
    pub fn new(
        look: Look,
        server: impl LocalServer,
        port_file: PortFile,
        log_file: &'static str,
    ) -> Self {
        Self {
            look,
            http: HttpPolicy::ThisComputer,
            links: OutsideLinks::Any,
            port_file,
            log_file,
            server: Box::new(server),
            menu: Vec::new(),
            extend: |builder| builder,
        }
    }
}

/// Runs the app until it quits. Call it first thing in `main`: it notes where
/// the program really is before anything can move it. `context` is
/// `tauri::generate_context!()`.
pub fn run(context: tauri::Context<tauri::Wry>, shell: Shell) -> tauri::Result<()> {
    app::run(context, shell)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;

    impl LocalServer for Nothing {
        fn launch(&self, _: &StartContext) -> Result<Launch, String> {
            Err("nothing to start".into())
        }

        fn stop_method(&self) -> StopMethod {
            StopMethod::Terminate(std::time::Duration::ZERO)
        }
    }

    #[test]
    fn an_app_that_says_nothing_gets_plain_http_on_this_computer_only_and_links_that_open() {
        let look = Look {
            name: "Test",
            logo_svg: "",
            theme_css: "",
            intro: "",
            example_url: "",
            example_name: "",
        };
        let shell = Shell::new(look, Nothing, PortFile::Plain("port"), "app.log");
        assert_eq!(shell.http, HttpPolicy::ThisComputer);
        assert_eq!(shell.links, OutsideLinks::Any);
    }
}
