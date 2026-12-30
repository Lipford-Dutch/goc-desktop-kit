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

    // The launcher: the crate's page, with this app's name and colours.
    d.js("location.href = navigator.userAgent.includes('Windows') ? 'http://tauri.localhost/index.html?view=switcher' : 'tauri://localhost/index.html?view=switcher'; 0");
    d.until("the list of servers opens", VIEW, &"view-switcher".into())?;
    d.holds("it has the app's name", "document.title === 'GoC Example'")?;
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
