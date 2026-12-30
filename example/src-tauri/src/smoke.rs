//! `goc-example-desktop --smoke` drives the running app through its own window
//! and exits 0 if the shell behaves. `--smoke-refused` does the same with the
//! list of servers `smoke.sh` writes, and `--smoke-relaunch` opens the app again
//! while it is quitting, and `--smoke-prepare` has the step before the server
//! fail and then take too long. CI runs it on macOS, Windows and Linux:
//! it is what shows that the page, the commands and the rules in the crate
//! work inside a real app.

use serde_json::Value;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, RunEvent, Wry};

const WAIT: Duration = Duration::from_secs(60);

pub fn plugin() -> tauri::plugin::TauriPlugin<Wry> {
    tauri::plugin::Builder::new("smoke")
        .on_event(|app, event| {
            let run = match std::env::args().nth(1).as_deref() {
                Some("--smoke") => run,
                Some("--smoke-refused") => run_refused,
                Some("--smoke-relaunch") => run_relaunch,
                Some("--smoke-prepare") => run_prepare,
                _ => return,
            };
            if matches!(event, RunEvent::Ready) {
                let app = app.clone();
                thread::spawn(move || {
                    let code = match run(&Driver { app: app.clone() }) {
                        Ok(passed) => {
                            println!("smoke: {passed}");
                            0
                        }
                        Err(why) => {
                            eprintln!("smoke: FAILED: {why}");
                            1
                        }
                    };
                    app.exit(code);
                });
            }
        })
        .build()
}

struct Driver {
    app: AppHandle,
}

impl Driver {
    fn js(&self, script: &str) -> Value {
        let (tell, told) = mpsc::channel();
        let Some(win) = self.app.get_webview_window("main") else {
            return Value::Null;
        };
        let _ = win.eval_with_callback(script, move |out| {
            let _ = tell.send(out);
        });
        told.recv_timeout(Duration::from_secs(5))
            .ok()
            .and_then(|out| serde_json::from_str(&out).ok())
            .unwrap_or(Value::Null)
    }

    /// Runs `script` until it gives `want`.
    fn until(&self, what: &str, script: &str, want: &Value) -> Result<(), String> {
        let deadline = Instant::now() + WAIT;
        loop {
            let got = self.js(script);
            if got == *want {
                println!("smoke: {what}");
                return Ok(());
            }
            if Instant::now() > deadline {
                let page = self.js("location.href + ' ' + document.body.innerText");
                return Err(format!("{what}: got {got}, wanted {want}, on {page}"));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn holds(&self, what: &str, script: &str) -> Result<(), String> {
        self.until(what, script, &Value::Bool(true))
    }

    /// What the example's server says of its job.
    fn job_is(&self, what: &str, want: &str) -> Result<(), String> {
        self.until(
            what,
            "fetch('/job').then(r => r.text()).then(t => { window.__job = t; }).catch(() => {});
             window.__job || null",
            &want.into(),
        )
    }

    /// Whether a page may call a command: "ok", or "refused".
    fn invoke(&self, what: &str, command: &str, want: &str) -> Result<(), String> {
        self.js(&format!(
            "window.__smoke = 'waiting';
             window.__TAURI_INTERNALS__.invoke('{command}').then(
               () => {{ window.__smoke = 'ok'; }}, () => {{ window.__smoke = 'refused'; }}); 0"
        ));
        self.until(what, "window.__smoke", &Value::from(want))
    }
}

/// The view the launcher shows, or null on any other page.
const VIEW: &str = "(document.querySelector('main > section:not(.hidden)') || {}).id || null";
const SWITCH: &str = "Switch Server / Workspace…";
const ON_SERVER: &str = "document.title === 'Example server'";

/// What a run says when all of it was right, for `smoke.sh`.
const PASSED: &str = "passed";

fn run(d: &Driver) -> Result<&'static str, String> {
    d.holds(
        "the bundled server starts and is shown at its first page",
        &format!(
            "{ON_SERVER} && location.hostname === '127.0.0.1' && location.search === '?first'"
        ),
    )?;
    let home = d.js("location.origin");

    d.invoke(
        "a server's page is refused the shell's commands",
        "plugin:goc-desktop|get_state",
        "refused",
    )?;
    d.invoke(
        "a server's page is refused the app's own commands",
        "example_greeting",
        "refused",
    )?;

    d.js("location.href = 'https://example.com/'; 0");
    // The address the launcher has on the other systems is an ordinary one here.
    d.js("location.href = navigator.userAgent.includes('Windows') ? 'https://tauri.localhost/' : 'http://tauri.localhost/'; 0");
    d.js("const f = document.createElement('iframe'); f.src = 'https://example.com/'; document.body.append(f); 0");
    thread::sleep(Duration::from_secs(2));
    d.holds("a server's page cannot leave its server", ON_SERVER)?;

    d.js("fetch('/job/start'); 0");
    d.job_is("a job is running", "running")?;

    run_menu(d)?;

    // The launcher: the crate's page, with this app's name and colours.
    d.js("location.href = navigator.userAgent.includes('Windows') ? 'http://tauri.localhost/index.html?view=switcher' : 'tauri://localhost/index.html?view=switcher'; 0");
    d.until("the list of servers opens", VIEW, &"view-switcher".into())?;
    d.holds("it has the app's name", "document.title === 'GoC Example'")?;
    send(
        d,
        "answers with no form open are refused",
        "{ name: 'a', secret: 'b' }",
        "No form is open.",
    )?;
    d.holds(
        "it has the app's colours and the crate's layout",
        "['#a34400', '#ff8a3d'].includes(getComputedStyle(document.documentElement).getPropertyValue('--brand').trim())
           && getComputedStyle(document.getElementById('panel')).borderRadius === '10px'",
    )?;
    d.js("const s = document.createElement('script'); s.textContent = 'window.__inline = true'; document.body.append(s); 0");
    d.holds(
        "it runs no script but its own",
        "window.__inline === undefined",
    )?;
    d.invoke(
        "the launcher may use the shell's commands",
        "plugin:goc-desktop|get_state",
        "ok",
    )?;
    d.invoke(
        "the launcher may use the app's own commands",
        "example_greeting",
        "ok",
    )?;

    // Servers.
    d.js("document.getElementById('btn-add').click();
          document.getElementById('input-url').value = 'https://127.1';
          document.getElementById('btn-form-save').click(); 0");
    d.holds(
        "a disguised address is refused in the form",
        "!document.getElementById('form-error').classList.contains('hidden')",
    )?;
    d.js(
        "document.getElementById('input-url').value = 'http://127.0.0.1:9';
          document.getElementById('input-name').value = 'Nobody';
          document.getElementById('btn-form-submit').click(); 0",
    );
    d.until(
        "a server that does not answer is reported",
        VIEW,
        &"view-error".into(),
    )?;
    d.js(
        "window.__TAURI_INTERNALS__.invoke('plugin:goc-desktop|get_state').then(state => {
           window.__desktopState({ ...state, serial: 1, phase: 'connecting' });
           window.__late = true; }); 0",
    );
    d.holds("news that comes late arrives", "window.__late === true")?;
    d.until("and changes nothing", VIEW, &"view-error".into())?;
    d.js("document.getElementById('btn-use-local').click(); 0");
    d.holds("the local workspace opens again", ON_SERVER)?;
    d.until("at the address it had before", "location.origin", &home)?;
    d.job_is(
        "the job the server was stopped in the middle of is finished",
        "done",
    )?;

    // A crash.
    d.js("fetch('/crash').catch(() => {}); 0");
    d.until("a crash is reported", VIEW, &"view-error".into())?;
    d.js("document.getElementById('btn-retry').click(); 0");
    d.holds("retry starts it again", ON_SERVER)?;
    d.until("at the same address", "location.origin", &home)?;
    Ok(PASSED)
}

/// The texts in the menu the app's items are in, "-" for a line.
fn menu_texts(d: &Driver, top: bool) -> Vec<String> {
    let at = usize::from(cfg!(target_os = "macos") && !top);
    let menu = d.app.menu().and_then(|menu| menu.items().ok());
    let items = menu
        .and_then(|items| {
            items
                .get(at)
                .and_then(|item| item.as_submenu()?.items().ok())
        })
        .unwrap_or_default();
    items
        .iter()
        .map(|item| match item.as_menuitem() {
            Some(item) => item.text().unwrap_or_default(),
            None => "-".into(),
        })
        .collect()
}

fn menu_is(d: &Driver, what: &str, want: &[&str]) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mut got = menu_texts(d, false);
        // What closes the menu is the system's own on a Mac.
        got.truncate(want.len());
        if got == want {
            println!("smoke: {what}");
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(format!("{what}: the menu is {got:?}"));
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The app's own items, and its form.
fn run_menu(d: &Driver) -> Result<(), String> {
    let desktop = goc_desktop::Desktop::of(&d.app).ok_or("no desktop")?;
    let data = desktop.data_dir().to_path_buf();
    let own = [SWITCH, "Reload", "-", "Greet", "Name the example…", "-"];
    menu_is(d, "the app's items are below Reload", &own)?;

    desktop.show_item("news", "Version 2 is here")?;
    desktop.show_item("news", "Version 3 is here")?;
    if cfg!(target_os = "macos") {
        menu_is(d, "and stay there", &own)?;
        if menu_texts(d, true).get(1).map(String::as_str) != Some("Version 3 is here") {
            return Err(format!("no news below About: {:?}", menu_texts(d, true)));
        }
    } else {
        let with_news = [&["Version 3 is here"][..], &own[..]].concat();
        menu_is(d, "an item with news comes first", &with_news)?;
    }
    desktop.hide_item("news")?;
    desktop.hide_item("greet")?;
    desktop.hide_item("name")?;
    menu_is(
        d,
        "a group that is empty has no line",
        &[SWITCH, "Reload", "-"],
    )?;
    if menu_texts(d, false).iter().filter(|t| *t == "-").count()
        > 1 + usize::from(cfg!(target_os = "macos"))
    {
        return Err(format!("a line is left: {:?}", menu_texts(d, false)));
    }
    desktop.show_item("name", "Name the example…")?;
    desktop.show_item("greet", "Greet")?;
    menu_is(d, "items come back in the app's order", &own)?;
    if desktop.show_item("other", "").is_ok() {
        return Err("an item the app does not have was shown".into());
    }

    desktop.choose_item("greet")?;
    let greeted = data.join("greeted");
    let port = d.js("location.port");
    let deadline = Instant::now() + WAIT;
    while std::fs::read_to_string(&greeted).ok().as_deref() != port.as_str() {
        if Instant::now() > deadline {
            return Err("the app's own code did not run".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    println!("smoke: an item runs the app's own code");

    // The form, opened from a page other than the first.
    d.js("location.href = '/second?x=1'; 0");
    d.holds("a second page is shown", "location.pathname === '/second'")?;
    desktop.choose_item("name")?;
    d.until("the form opens", VIEW, &"view-form".into())?;
    d.until(
        "in the app's words",
        "['app-form-title', 'app-form-text', 'btn-app-form-submit', 'btn-app-form-close', 'app-form-fields'].map(id => document.getElementById(id).textContent).join('|')",
        &"Name the example|This form is the app's own. The shell draws it.|Save it|Never mind|NameSecret".into(),
    )?;

    // What only a page that is not the form could send.
    for (what, answers) in [
        (
            "a field the form does not have is refused",
            "{ name: 'a', secret: 'b', path: 'c' }",
        ),
        ("a form with a field missing is refused", "{ name: 'a' }"),
    ] {
        send(d, what, answers, "These are not the fields of this form.")?;
    }
    if data.join("named").exists() {
        return Err("the app was given an answer that was refused".into());
    }

    d.js(
        "document.getElementById('app-form-field-0').value = 'Ann <i>';
          document.getElementById('btn-app-form-submit').click(); 0",
    );
    d.until(
        "what the app refuses is said",
        "document.getElementById('app-form-error').textContent",
        &"Enter a secret.".into(),
    )?;
    d.js(
        "document.getElementById('app-form-field-1').value = 'hunter2';
          document.getElementById('btn-app-form-submit').click(); 0",
    );
    d.until(
        "what the app says of it is shown as text",
        "document.getElementById('app-form-done').textContent",
        &"Saved for <b>Ann <i></b>.".into(),
    )?;
    d.holds(
        "the secret is gone from the page, and the button closes it",
        "document.getElementById('app-form-field-1').value === ''
           && !document.documentElement.outerHTML.includes('hunter2')
           && document.getElementById('btn-app-form-close').textContent === 'Done'",
    )?;
    if std::fs::read_to_string(data.join("named")).ok().as_deref() != Some("Ann <i>/hunter2") {
        return Err("the app did not get what was typed".into());
    }
    d.js("document.getElementById('btn-app-form-close').click(); 0");
    d.holds(
        "closing it goes back to the page it was opened from",
        &format!("{ON_SERVER} && location.pathname + location.search === '/second?x=1'"),
    )?;
    send(
        d,
        "a server's page cannot send a form",
        "{ name: 'a', secret: 'b' }",
        "not allowed",
    )?;
    let log = std::fs::read_to_string(data.join("example.log")).unwrap_or_default();
    if log.contains("hunter2") {
        return Err("the secret is in the log".into());
    }
    Ok(())
}

/// Sends `answers` as the page would, and expects an error with `why` in it.
fn send(d: &Driver, what: &str, answers: &str, why: &str) -> Result<(), String> {
    d.js(&format!(
        "window.__sent = null;
         window.__TAURI_INTERNALS__.invoke('plugin:goc-desktop|submit_form', {{ answers: {answers} }})
           .then(() => {{ window.__sent = 'accepted'; }}, e => {{ window.__sent = String(e); }}); 0"
    ));
    d.holds(what, &format!("(window.__sent || '').includes('{why}')"))
}

fn run_refused(d: &Driver) -> Result<&'static str, String> {
    d.until(
        "nothing is opened while the server in use is refused",
        VIEW,
        &"view-switcher".into(),
    )?;
    d.holds(
        "the refused server is listed, and cannot be connected to",
        "(() => { const row = document.querySelectorAll('.profile')[1];
           return row.innerText.includes('Old office') && row.innerText.includes('https://127.1')
             && [...row.querySelectorAll('button')].map(b => b.textContent).join() === 'Edit,Remove'; })()",
    )?;
    d.js("document.querySelector('.profile button').click(); 0");
    d.holds("choosing the local workspace opens it", ON_SERVER)?;
    Ok(PASSED)
}

/// The step before the server fails, then works, then is still going on when
/// the app quits.
fn run_prepare(d: &Driver) -> Result<&'static str, String> {
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let log = serde_json::to_string(&data.join("example.log")).map_err(|e| e.to_string())?;
    d.until("a step that fails is reported", VIEW, &"view-error".into())?;
    d.holds(
        "with where the log is",
        &format!("document.getElementById('error').textContent.includes({log})"),
    )?;
    std::fs::remove_file(data.join("prepare-badly")).map_err(|e| e.to_string())?;
    d.js("document.getElementById('btn-retry').click(); 0");
    d.holds(
        "retry does the step again, then starts the server",
        ON_SERVER,
    )?;

    std::fs::write(data.join("prepare-slowly"), "").map_err(|e| e.to_string())?;
    d.js("fetch('/crash').catch(() => {}); 0");
    d.until("the server is gone", VIEW, &"view-error".into())?;
    d.js("document.getElementById('btn-retry').click(); 0");
    d.until(
        "a step that goes on is shown",
        "document.getElementById('status').textContent",
        &"Getting GoC Example ready…".into(),
    )?;
    Ok(PASSED)
}

/// The first run quits, slowly, and is opened again meanwhile. The second is
/// the one that must follow from that, and says that it came.
fn run_relaunch(d: &Driver) -> Result<&'static str, String> {
    d.holds("the bundled server is shown", ON_SERVER)?;
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let slow = data.join("slow");
    if slow.exists() {
        std::fs::remove_file(slow).map_err(|e| e.to_string())?;
        std::fs::write(data.join("relaunched"), "").map_err(|e| e.to_string())?;
        return Ok("passed again");
    }
    std::fs::write(slow, "").map_err(|e| e.to_string())?;
    let app = std::env::current_exe().map_err(|e| e.to_string())?;
    thread::spawn(move || {
        thread::sleep(Duration::from_secs(1));
        let _ = std::process::Command::new(app)
            .arg("--smoke-relaunch")
            .spawn();
    });
    Ok(PASSED)
}
