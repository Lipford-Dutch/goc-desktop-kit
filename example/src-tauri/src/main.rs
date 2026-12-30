#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod smoke;

use goc_desktop::{
    Launch, LocalServer, Look, OutsideLinks, PortFile, Preparation, Shell, StartContext, StopMethod,
};
use std::process::Command;
use std::time::Duration;

struct ExampleServer;

fn server(ctx: &StartContext) -> Result<Command, String> {
    let name = if cfg!(windows) {
        "goc-example-server.exe"
    } else {
        "goc-example-server"
    };
    let file = ctx.resources.file(&format!("resources/bin/{name}"))?;
    Ok(Command::new(file))
}

impl LocalServer for ExampleServer {
    fn prepare(&self, ctx: &StartContext) -> Result<Option<Preparation>, String> {
        let mut command = server(ctx)?;
        command.arg("prepare").arg(ctx.data_dir);
        Ok(Some(Preparation::new(command, Duration::from_secs(300))))
    }

    fn launch(&self, ctx: &StartContext) -> Result<Launch, String> {
        let mut command = server(ctx)?;
        command.arg(ctx.port.to_string()).arg(ctx.data_dir);
        if matches!(self.stop_method(), StopMethod::Request { .. }) {
            let control = format!("{} {}", ctx.control.port, ctx.control.token);
            command.env("GOC_EXAMPLE_CONTROL", control);
        }
        Ok(Launch::new(command, "/?first"))
    }

    fn stop_method(&self) -> StopMethod {
        let timeout = Duration::from_secs(5);
        // An app has one way. The example's second test run tries another.
        if std::env::args().any(|a| a == "--smoke-refused") {
            return StopMethod::CloseInput(timeout);
        }
        StopMethod::Request {
            path: "/stop?token=",
            timeout,
        }
    }
}

/// A command of the app's own, beside the shell's.
#[tauri::command]
fn example_greeting() -> &'static str {
    "hello"
}

fn main() {
    let look = Look {
        name: "GoC Example",
        logo_svg: r#"<svg viewBox="0 0 150 32" width="150" height="32" role="img" aria-label="GoC Example"><rect x="2" y="2" width="28" height="28" rx="6" fill="var(--brand)"/><text x="40" y="22" font-size="18" font-weight="600" fill="var(--ink)">Example</text></svg>"#,
        theme_css: include_str!("theme.css"),
        intro: "Use the example server on this computer, or connect to another one.",
        example_url: "https://app.example.org",
        example_name: "Office",
    };
    let port_file = PortFile::Plain("local-port");
    let mut shell = Shell::new(look, ExampleServer, port_file, "example.log");
    // Its server's page tries to leave by itself, which must do nothing.
    shell.links = OutsideLinks::NewWindow;
    shell.extend = |builder| {
        builder
            .invoke_handler(tauri::generate_handler![example_greeting])
            .plugin(smoke::plugin())
    };
    goc_desktop::run(tauri::generate_context!(), shell).expect("the example could not start");
}
