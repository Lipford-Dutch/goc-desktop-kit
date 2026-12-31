#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod smoke;

use goc_desktop::{
    Action, Field, FieldKind, Form, Launch, LocalServer, Look, MenuItem, OutsideLinks, PortFile,
    Preparation, Shell, StartContext, StopMethod,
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
        // An app has one way. Two of the example's tests try another.
        let input = std::env::var_os("GOC_EXAMPLE_CLOSE_INPUT").is_some();
        if input || std::env::args().any(|a| a == "--smoke-refused") {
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

/// Items of the app's own: one that does something at once, one that asks for
/// something first, and one that is only there when there is news.
fn menu() -> Vec<MenuItem> {
    let field = |id, label, kind| Field { id, label, kind };
    let form = Form {
        title: "Name the example",
        text: "This form is the app's own. The shell draws it.",
        fields: vec![
            field("name", "Name", FieldKind::Text),
            field("secret", "Secret", FieldKind::Password),
        ],
        submit: "Save it",
        busy: "Saving…",
        cancel: "Never mind",
        close: "Done",
        on_submit: Box::new(|desktop, answers| {
            let (name, secret) = (answers.get("name"), answers.get("secret"));
            // For the smoke test: work until it says to go on, and go wrong.
            #[cfg(target_os = "macos")]
            smoke::SAVES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let go_on = desktop.data_dir().join("go-on");
            while name == "slow" && !go_on.exists() {
                std::thread::sleep(Duration::from_millis(50));
            }
            assert_ne!(name, "panic", "on purpose");
            if secret.is_empty() {
                return Err("Enter a secret.".into());
            }
            std::fs::write(desktop.data_dir().join("named"), format!("{name}/{secret}"))
                .map_err(|e| e.to_string())?;
            Ok(format!("Saved for <b>{name}</b>."))
        }),
    };
    let greet = |desktop: &goc_desktop::Desktop| {
        let port = desktop.local_port().unwrap_or_default();
        let _ = std::fs::write(desktop.data_dir().join("greeted"), port.to_string());
    };
    vec![
        MenuItem::new("greet", "Greet", Action::Run(Box::new(greet))),
        MenuItem::new("name", "Name the example…", Action::Form(form)),
        MenuItem::new("news", "", Action::Run(Box::new(|_| {})))
            .at_top()
            .hidden(),
    ]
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
    shell.menu = menu();
    shell.extend = |builder| {
        builder
            .invoke_handler(tauri::generate_handler![example_greeting])
            .plugin(smoke::plugin())
    };
    goc_desktop::run(tauri::generate_context!(), shell).expect("the example could not start");
}
