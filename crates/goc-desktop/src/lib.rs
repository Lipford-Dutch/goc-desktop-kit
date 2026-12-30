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
mod files;
mod launcher;
mod navigation;
mod origin;
mod resources;
mod server;
mod store;

pub use files::{create_private_dir, random_hex, write_private};
pub use launcher::Look;
pub use navigation::OutsideLinks;
pub use origin::HttpPolicy;
pub use resources::Resources;
pub use server::{Control, Launch, LocalServer, PortFile, StartContext, StopMethod};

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
