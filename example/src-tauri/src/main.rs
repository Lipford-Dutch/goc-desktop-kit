#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod smoke;

use goc_desktop::{
    HttpPolicy, Launch, LocalServer, Look, PortFile, Shell, StartContext, StopMethod,
};
use std::process::Command;
use std::time::Duration;

struct ExampleServer;

impl LocalServer for ExampleServer {
    fn launch(&self, ctx: &StartContext) -> Result<Launch, String> {
        let name = if cfg!(windows) {
            "goc-example-server.exe"
        } else {
            "goc-example-server"
        };
        let mut command = Command::new(ctx.resource_dir.join("resources/bin").join(name));
        command.arg(ctx.port.to_string());
        Ok(Launch {
            command,
            open_path: "/?first".into(),
        })
    }

    fn stop_method(&self) -> StopMethod {
        StopMethod::CloseInput(Duration::from_secs(5))
    }
}

/// A command of the app's own, beside the shell's.
#[tauri::command]
fn example_greeting() -> &'static str {
    "hello"
}

fn main() {
    let shell = Shell {
        look: Look {
            name: "GoC Example",
            logo_svg: r#"<svg viewBox="0 0 150 32" width="150" height="32" role="img" aria-label="GoC Example"><rect x="2" y="2" width="28" height="28" rx="6" fill="var(--brand)"/><text x="40" y="22" font-size="18" font-weight="600" fill="var(--ink)">Example</text></svg>"#,
            theme_css: include_str!("theme.css"),
            intro: "Use the example server on this computer, or connect to another one.",
            example_url: "https://app.example.org",
            example_name: "Office",
        },
        http: HttpPolicy::ThisComputer,
        port_file: PortFile::Plain("local-port"),
        log_file: "example.log",
        server: Box::new(ExampleServer),
        extend: |builder| {
            builder
                .invoke_handler(tauri::generate_handler![example_greeting])
                .plugin(smoke::plugin())
        },
    };
    goc_desktop::run(tauri::generate_context!(), shell).expect("the example could not start");
}
