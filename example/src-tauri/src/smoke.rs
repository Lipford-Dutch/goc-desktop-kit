//! `goc-example-desktop --smoke` drives the running app through its own window
//! and exits 0 if the shell behaves. `--smoke-refused` does the same with the
//! list of servers `smoke.sh` writes, and `--smoke-relaunch` opens the app again
//! while it is quitting, `--smoke-prepare` has the step before the server
//! fail and then take too long, `--smoke-box` quits while a message box is
//! open, and `--smoke-download` and `--smoke-downloads` while one or three
//! downloads are under way. `--smoke-question` is for macOS alone, where the shell
//! draws what a page asks: it does the same with a question. CI runs it on macOS,
//! Windows and Linux:
//! it is what shows that the page, the commands and the rules in the crate
//! work inside a real app.

use serde_json::Value;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager, RunEvent, Wry};

const WAIT: Duration = Duration::from_secs(60);

pub fn plugin() -> tauri::plugin::TauriPlugin<Wry> {
    tauri::plugin::Builder::new("smoke")
        .on_event(|app, event| {
            let run: fn(&Driver) -> Result<&'static str, String> =
                match std::env::args().nth(1).as_deref() {
                    Some("--smoke") => run,
                    Some("--smoke-refused") => run_refused,
                    Some("--smoke-relaunch") => run_relaunch,
                    Some("--smoke-prepare") => run_prepare,
                    Some("--smoke-box") => run_box,
                    Some("--smoke-download") => |d: &Driver| run_downloads(d, 1),
                    Some("--smoke-downloads") => |d: &Driver| run_downloads(d, 3),
                    #[cfg(target_os = "macos")]
                    Some("--smoke-question") => run_question,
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
                    #[cfg(target_os = "macos")]
                    let from_the_dock = ["--smoke-box", "--smoke-download", "--smoke-question"];
                    #[cfg(target_os = "macos")]
                    if std::env::args().any(|a| from_the_dock.contains(&a.as_str())) {
                        return quit_from_the_dock(&app);
                    }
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
    downloads(d)?;
    questions(d)?;

    // The launcher: the crate's page, with this app's name and colours.
    d.js("location.href = navigator.userAgent.includes('Windows') ? 'http://tauri.localhost/index.html?view=switcher' : 'tauri://localhost/index.html?view=switcher'; 0");
    d.until("the list of servers opens", VIEW, &"view-switcher".into())?;
    d.holds("it has the app's name", "document.title === 'GoC Example'")?;
    send(
        d,
        "answers with no form open are refused",
        "1, answers: { name: 'a', secret: 'b' }",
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

    // A crash, on a page that a form was left for with Back.
    d.js("location.href = '/four'; 0");
    d.holds("a fourth page is shown", "location.pathname === '/four'")?;
    open_form(d)?;
    d.js("history.back(); 0");
    d.holds("Back leaves the form", "location.pathname === '/four'")?;
    d.js("fetch('/crash').catch(() => {}); 0");
    d.until(
        "a crash is reported, not the form",
        VIEW,
        &"view-error".into(),
    )?;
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
    open_form(d)?;
    screenshot("GOC_EXAMPLE_SCREENSHOT");
    d.until(
        "in the app's words",
        "['app-form-title', 'app-form-text', 'btn-app-form-submit', 'btn-app-form-close', 'app-form-fields'].map(id => document.getElementById(id).textContent).join('|')",
        &"Name the example|This form is the app's own. The shell draws it.|Save it|Never mind|NameSecret".into(),
    )?;

    // What only a page that is not the form could send.
    for (what, answers) in [
        (
            "a field the form does not have is refused",
            "1, answers: { name: 'a', secret: 'b', path: 'c' }",
        ),
        (
            "a form with a field missing is refused",
            "1, answers: { name: 'a' }",
        ),
    ] {
        send(d, what, answers, "These are not the fields of this form.")?;
    }
    for (what, answers, why) in [
        (
            "answers for another form are refused",
            "7, answers: { name: 'a', secret: 'b' }",
            "This form is no longer the open one.",
        ),
        (
            "an answer that is far too long is refused",
            "1, answers: { name: 'a'.repeat(20e6), secret: 'b' }",
            "What you entered is too long.",
        ),
    ] {
        send(d, what, answers, why)?;
    }
    if data.join("named").exists() {
        return Err("the app was given an answer that was refused".into());
    }

    d.js(
        "for (const how of [{ isComposing: true }, { keyCode: 229 }]) {
            document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', ...how }));
          } 0",
    );
    thread::sleep(Duration::from_secs(1));
    d.until(
        "Escape while text is composed leaves the form open",
        VIEW,
        &"view-form".into(),
    )?;

    fill_and_send(d, "Ann <i>", "");
    d.until(
        "what the app refuses is said",
        ERROR,
        &"Enter a secret.".into(),
    )?;
    fill_and_send(d, "panic", "hunter1");
    d.until(
        "an app that fails in a way nobody meant is told in the shell's words",
        ERROR,
        &"Something went wrong, and this may not have been done. Check before you try again."
            .into(),
    )?;
    d.holds(
        "the secret is gone from the page after a failure too",
        "document.getElementById('app-form-field-1').value === ''
           && document.getElementById('app-form-field-0').value === 'panic'",
    )?;
    fill_and_send(d, "Ann <i>", "hunter2");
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
        "1, answers: { name: 'a', secret: 'b' }",
        "not allowed",
    )?;

    // Left with the browser's Back.
    open_form(d)?;
    d.js("document.getElementById('app-form-field-1').value = 'hunter3'; history.back(); 0");
    d.holds("Back leaves the form", "location.pathname === '/second'")?;
    d.js("history.forward(); 0");
    d.until(
        "Forward does not bring it back",
        VIEW,
        &"view-switcher".into(),
    )?;
    d.holds(
        "nor what was typed in it",
        "[...document.querySelectorAll('#app-form input')].every(i => i.value === '')",
    )?;
    d.js("history.back(); 0");
    d.holds("Back again", "location.pathname === '/second'")?;
    d.js("location.href = '/third'; 0");
    d.holds("a third page is shown", "location.pathname === '/third'")?;
    open_form(d)?;
    d.js("document.getElementById('btn-app-form-close').click(); 0");
    d.holds(
        "closing it goes back to the third page, not the second",
        "location.pathname === '/third'",
    )?;

    // Closed while the app works on it, and opened and sent again.
    open_form(d)?;
    fill_and_send(d, "slow", "hunter4");
    d.until(
        "the form says that the app works on it",
        "document.getElementById('btn-app-form-submit').textContent",
        &"Saving…".into(),
    )?;
    d.js("document.getElementById('btn-app-form-close').click(); 0");
    d.holds("it can be closed", "location.pathname === '/third'")?;
    open_form(d)?;
    fill_and_send(d, "Bob", "hunter5");
    d.until(
        "but the next has to wait",
        ERROR,
        &"The last one is still being worked on. Wait a moment and try again.".into(),
    )?;
    std::fs::write(data.join("go-on"), "").map_err(|e| e.to_string())?;
    d.js("document.getElementById('btn-app-form-close').click(); 0");
    d.holds("the third page is back", "location.pathname === '/third'")?;

    let log = std::fs::read_to_string(data.join("example.log")).unwrap_or_default();
    if !log.contains("the app's code for the form name panicked") {
        return Err("the log does not say that the app's code failed".into());
    }
    if log.contains("hunter") {
        return Err("the secret is in the log".into());
    }
    Ok(())
}

const ERROR: &str = "document.getElementById('app-form-error').textContent";

fn open_form(d: &Driver) -> Result<(), String> {
    goc_desktop::Desktop::of(&d.app)
        .ok_or("no desktop")?
        .choose_item("name")?;
    d.until("the form opens", VIEW, &"view-form".into())
}

fn fill_and_send(d: &Driver, name: &str, secret: &str) {
    d.js(&format!(
        "document.getElementById('app-form-field-0').value = '{name}';
         document.getElementById('app-form-field-1').value = '{secret}';
         document.getElementById('btn-app-form-submit').click(); 0"
    ));
}

/// Without a console window, which would be in front of the app.
fn powershell() -> std::process::Command {
    #[allow(unused_mut)]
    let mut command = std::process::Command::new("powershell");
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    command
}

/// A picture of the screen, for a person to look at, if CI names a file for it.
fn screenshot(name: &str) {
    let Some(file) = std::env::var_os(name) else {
        return;
    };
    // The first view of a run is drawn seconds late on a virtual screen.
    thread::sleep(Duration::from_secs(5));
    let mut command = if cfg!(target_os = "macos") {
        let mut command = std::process::Command::new("screencapture");
        command.arg("-x").arg(file);
        command
    } else if cfg!(windows) {
        let mut command = powershell();
        let script = std::env::temp_dir().join("goc-example-picture.ps1");
        let _ = std::fs::write(&script, include_str!("picture.ps1"));
        command
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(script)
            .env("PICTURE", file)
            .env("APP", std::process::id().to_string());
        command
    } else {
        let mut command = std::process::Command::new("import");
        command.args(["-window", "root"]).arg(file);
        command
    };
    println!("smoke: screenshot: {:?}", command.status());
}

/// Sends `sent`, a serial and the answers, as the page would, and expects to be
/// told `why` not.
fn send(d: &Driver, what: &str, sent: &str, why: &str) -> Result<(), String> {
    d.js(&format!(
        "window.__sent = null;
         window.__TAURI_INTERNALS__.invoke('plugin:goc-desktop|submit_form', {{ serial: {sent} }})
           .then(r => {{ window.__sent = r.done ? 'accepted' : r.text; }}, e => {{ window.__sent = String(e); }}); 0"
    ));
    d.holds(what, &format!("(window.__sent || '').includes('{why}')"))
}

fn eventually(what: &str, is: impl Fn() -> bool) -> Result<(), String> {
    let deadline = Instant::now() + WAIT;
    while !is() {
        if Instant::now() > deadline {
            return Err(format!("not so: {what}"));
        }
        thread::sleep(Duration::from_millis(50));
    }
    println!("smoke: {what}");
    Ok(())
}

/// Some versions of WebKit on Linux put a line in place of each space.
fn download_name(file: &std::path::Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    if cfg!(target_os = "linux") {
        name.replace('_', " ")
    } else {
        name.into()
    }
}

/// The person's folder, and the files the downloads here make in it.
fn download_files(d: &Driver) -> Result<Vec<std::path::PathBuf>, String> {
    let home = d.app.path().home_dir().map_err(|e| e.to_string())?;
    // Linux has no setting for downloads where nobody made one, as in CI.
    let dir = d.app.path().download_dir();
    let dir = dir.unwrap_or(home.join("Downloads"));
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| download_name(path).starts_with("goc example "))
        .collect();
    files.sort();
    Ok(files)
}

/// Asks for a file as a person does with a link in the page.
fn click_download(d: &Driver, path: &str) -> Result<(), String> {
    d.holds("the page is ready", "document.readyState === 'complete'")?;
    d.js(&format!(
        "window.__link = document.createElement('a'); __link.href = '{path}'; __link.download = ''; document.body.append(__link); 0"
    ));
    #[cfg(windows)]
    return press_link(d);
    #[cfg(not(windows))]
    {
        d.js("__link.click(); 0");
        Ok(())
    }
}

/// WebView2 asks before it saves a second file that no person asked for, so
/// here the key is really pressed. Explorer, showing the last download, can come
/// to the front just then and get the key instead: then it is pressed again.
#[cfg(windows)]
fn press_link(d: &Driver) -> Result<(), String> {
    d.js("window.__pressed = false; __link.addEventListener('click', () => { window.__pressed = true; }); 0");
    for _ in 0..10 {
        d.js("__link.focus(); 0");
        press(d, true);
        thread::sleep(Duration::from_millis(500));
        if d.js("window.__pressed") == true {
            return Ok(());
        }
    }
    Err("the link could not be pressed".into())
}

/// Enter or Escape, for whatever has the focus in the window.
#[cfg(windows)]
fn press(d: &Driver, enter: bool) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, KEYEVENTF_KEYUP, VK_ESCAPE, VK_RETURN,
    };
    if let Some(win) = d.app.get_webview_window("main") {
        let _ = win.set_focus();
        let _ = AsRef::<tauri::Webview>::as_ref(&win).set_focus();
    }
    thread::sleep(Duration::from_millis(500));
    let key = if enter { VK_RETURN } else { VK_ESCAPE } as u8;
    for how in [0, KEYEVENTF_KEYUP] {
        unsafe { keybd_event(key, 0, how, 0) };
    }
}

/// Where downloads go, what they are called there, and what is said when one
/// fails.
fn downloads(d: &Driver) -> Result<(), String> {
    let left = download_files(d)?;
    if !left.is_empty() {
        return Err(format!("{left:?} are already there; not touching them"));
    }
    let there = |names: &[&str]| {
        let files = download_files(d).unwrap_or_default();
        files.len() == names.len()
            && files.iter().zip(names).all(|(file, name)| {
                download_name(file) == *name
                    && std::fs::read_to_string(file).ok().as_deref() == Some("a file")
            })
    };
    let result = (|| {
        click_download(d, "/save")?;
        eventually("a download goes to the Downloads folder", || {
            there(&["goc example v1.2.pdf"])
        })?;
        shown_in_its_folder(&download_files(d)?[0])?;
        click_download(d, "/save")?;
        let both = ["goc example v1.2 (1).pdf", "goc example v1.2.pdf"];
        eventually("the second of a name is numbered before its ending", || {
            there(&both)
        })?;
        click_download(d, "/save-slowly?1")?;
        thread::sleep(Duration::from_millis(500));
        click_download(d, "/save-slowly?2")?;
        eventually("two of a name at the same time are both kept", || {
            there(&[
                "goc example at once (1).csv",
                "goc example at once.csv",
                both[0],
                both[1],
            ])
        })?;
        // Here the web view tries again by itself.
        #[cfg(windows)]
        {
            click_download(d, "/save-cut-once")?;
            eventually("one that is tried again keeps its name", || {
                there(&[
                    "goc example at once (1).csv",
                    "goc example at once.csv",
                    "goc example cut once.csv",
                    both[0],
                    both[1],
                ])
            })?;
        }
        failed_downloads(d)
    })();
    let files = download_files(d)?;
    for file in &files {
        std::fs::remove_file(file).map_err(|e| e.to_string())?;
    }
    result.map_err(|why| format!("{why}; there are {files:?}"))
}

fn failed_downloads(d: &Driver) -> Result<(), String> {
    d.holds(
        "a server's page asks its questions with the browser's own confirm",
        "[alert, confirm, prompt].every(f => /native code/.test(f))",
    )?;
    let kept = download_files(d)?;
    for which in 1..=2 {
        click_download(d, &format!("/save-broken?{which}"))?;
        thread::sleep(Duration::from_millis(500));
    }
    eventually("a download that fails is reported in a message box", || {
        boxes(d) == 1
    })?;
    d.holds(
        "while it is open the window goes on working",
        "(window.__beat = (window.__beat || 0) + 1) > 3",
    )?;
    // Finder or Explorer may be in front. On a screen with no window manager, as
    // CI's Linux has, this would put the window before its own box.
    if let Some(win) = d
        .app
        .get_webview_window("main")
        .filter(|_| !cfg!(target_os = "linux"))
    {
        let _ = win.set_focus();
    }
    screenshot("GOC_EXAMPLE_BOX_SCREENSHOT");
    if boxes(d) != 1 {
        return Err(format!("{} message boxes are open", boxes(d)));
    }
    let count = AtomicUsize::new(0);
    eventually(
        "the second waits for the first, and both can be closed",
        || {
            if boxes(d) == 1 {
                count.fetch_add(1, Ordering::SeqCst);
                close_box(d);
                // It is gone at once, and the next one takes a moment.
                thread::sleep(Duration::from_secs(1));
            }
            boxes(d) == 0
        },
    )?;
    let count = count.into_inner();
    if count != 2 {
        return Err(format!("{count} message boxes came, not 2"));
    }
    d.js("location.href = '/after'; 0");
    d.holds(
        "the window still answers afterwards",
        "location.pathname === '/after'",
    )?;
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let log = std::fs::read_to_string(data.join("example.log")).unwrap_or_default();
    if log.matches("a download could not be saved to").count() != 2 || log.contains("notes") {
        return Err("the log does not say, without a name, that two failed".into());
    }
    what_is_left(d, &kept, cfg!(target_os = "macos"))?;
    // Linux takes this one for a whole file.
    if cfg!(not(target_os = "linux")) {
        println!("smoke: waiting until there may be more boxes");
        thread::sleep(Duration::from_secs(61));
        for path in ["/save-cut", "/save-cut-tag"] {
            println!("smoke: {path}");
            click_download(d, path)?;
            eventually("a lost connection is reported", || boxes(d) == 1)?;
            close_box(d);
            eventually("and that can be closed", || boxes(d) == 0)?;
            // Longer than any of the web view's own tries.
            thread::sleep(Duration::from_secs(8));
            if boxes(d) != 0 {
                return Err("a lost connection is reported twice".into());
            }
            // Without a tag WebView2 removes it itself. WebKit on macOS never does.
            let stays = cfg!(target_os = "macos") || path == "/save-cut-tag";
            what_is_left(d, &kept, stays)?;
        }
        // On Linux WebKit itself removes what is there, whoever put it there.
        others_files(d, &kept)?;
        #[cfg(windows)]
        two_of_one_address(d, &kept)?;
    }
    println!("smoke: waiting until there may be more boxes");
    thread::sleep(Duration::from_secs(61));
    // Windows says why it failed, so there the shell does not ask the folder.
    if cfg!(not(windows)) {
        slow_folder(d, &kept)?;
    }
    later_file(d)
}

/// Whether a part `stays` is the web view's choice. The log says it as the box
/// does. The next step begins without one.
fn what_is_left(d: &Driver, kept: &[std::path::PathBuf], stays: bool) -> Result<(), String> {
    let parts = download_files(d)?.len() - kept.len();
    if stays != (parts > 0) || stays != log_ends(d, MAY_BE_THERE).is_ok() {
        return Err(format!(
            "{parts} parts are left, and the log says otherwise"
        ));
    }
    println!("smoke: the box and the log say whether a part is left");
    remove_parts(d, kept)
}

fn remove_parts(d: &Driver, kept: &[std::path::PathBuf]) -> Result<(), String> {
    while let Some(part) = part_of(d, kept) {
        println!("smoke: the part is called {:?}", download_name(&part));
        std::fs::remove_file(part).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A folder on a network, or a disk that is asleep, can take long to answer.
fn slow_folder(d: &Driver, kept: &[std::path::PathBuf]) -> Result<(), String> {
    let asked = goc_desktop::smoke::slow_folder(Duration::from_secs(30));
    click_download(d, "/save-broken?1")?;
    let asked = asked.recv_timeout(WAIT).map_err(|e| e.to_string())?;
    eventually("a failure is reported while the folder is slow", || {
        boxes(d) == 1
    })?;
    let took = asked.elapsed();
    println!("smoke: that took {took:?}");
    if took > Duration::from_secs(4) {
        return Err("the box waited for the folder".into());
    }
    log_ends(d, MAY_BE_THERE)?;
    close_box(d);
    eventually("and that can be closed", || boxes(d) == 0)?;
    goc_desktop::smoke::slow_folder(Duration::ZERO);
    remove_parts(d, kept)
}

/// After the message a person saves the file again, with another program. That
/// one stays, however much later.
fn later_file(d: &Driver) -> Result<(), String> {
    let (tell, told) = mpsc::channel();
    goc_desktop::smoke::when_named(move |file| {
        let _ = tell.send(file.to_owned());
    });
    click_download(d, "/save-broken?2")?;
    let file = told.recv_timeout(WAIT).map_err(|e| e.to_string())?;
    eventually("a download fails", || boxes(d) == 1)?;
    // As most programs save: a new file takes the place of what was there.
    let new = file.with_extension("new");
    std::fs::write(&new, OTHERS)
        .and_then(|()| std::fs::rename(&new, &file))
        .map_err(|e| e.to_string())?;
    let saved = Instant::now();
    close_box(d);
    for seconds in [1, 5, 40] {
        thread::sleep(Duration::from_secs(seconds).saturating_sub(saved.elapsed()));
        let now = std::fs::read_to_string(&file);
        if now.as_deref().ok() != Some(OTHERS) {
            return Err(format!(
                "after {seconds} s the other program's file is {now:?}"
            ));
        }
        println!("smoke: after {seconds} s the other program's file is there, and whole");
    }
    if boxes(d) != 0 {
        return Err("a failure is reported twice".into());
    }
    std::fs::remove_file(file).map_err(|e| e.to_string())
}

/// Both are cut off and tried again, and WebView2 does not say which is which.
#[cfg(windows)]
fn two_of_one_address(d: &Driver, kept: &[std::path::PathBuf]) -> Result<(), String> {
    println!("smoke: waiting until there may be more boxes");
    thread::sleep(Duration::from_secs(61));
    for _ in 0..2 {
        click_download(d, "/save-cut-tag")?;
    }
    for what in ["one of two is reported", "and the other"] {
        eventually(what, || boxes(d) == 1)?;
        log_ends(d, MAY_BE_THERE)?;
        close_box(d);
        thread::sleep(Duration::from_secs(1));
    }
    let files = download_files(d)?;
    let parts: Vec<_> = files.iter().filter(|file| !kept.contains(file)).collect();
    if boxes(d) != 0 || parts.len() != 2 {
        return Err(format!("{} boxes, and there are {parts:?}", boxes(d)));
    }
    for part in parts {
        std::fs::remove_file(part).map_err(|e| e.to_string())?;
    }
    // Their names are free again, as they are if nothing is held any more.
    click_download(d, "/save-cut-tag")?;
    eventually("the next one gets the first name", || {
        part_of(d, kept).is_some_and(|file| file.ends_with("goc example cut off.csv"))
    })?;
    eventually("and is reported", || boxes(d) == 1)?;
    close_box(d);
    while let Some(part) = part_of(d, kept) {
        std::fs::remove_file(part).map_err(|e| e.to_string())?;
    }
    Ok(())
}

const MAY_BE_THERE: &str = "a part of it may be there";

/// What the log says of the last failed download, as the box does.
fn log_ends(d: &Driver, with: &str) -> Result<(), String> {
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let log = std::fs::read_to_string(data.join("example.log")).unwrap_or_default();
    let said = |line: &&str| line.contains("a download could not be saved to");
    match log.lines().rfind(said) {
        Some(line) if line.trim_end().ends_with(with) => Ok(()),
        line => Err(format!("{line:?} does not say \"{with}\"")),
    }
}

fn part_of(d: &Driver, kept: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    let files = download_files(d).ok()?;
    files.into_iter().find(|file| !kept.contains(file))
}

/// Another program saves a file at a download's name before that fails. It must
/// not be lost.
fn others_files(d: &Driver, kept: &[std::path::PathBuf]) -> Result<(), String> {
    println!("smoke: waiting until there may be more boxes");
    thread::sleep(Duration::from_secs(61));
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let part = || {
        eventually("a part is there", || part_of(d, kept).is_some())?;
        // On Windows the web view has it open for as long as a try lasts.
        thread::sleep(Duration::from_millis(500));
        part_of(d, kept).ok_or("the part has gone".to_string())
    };
    let save = |file: &std::path::Path| std::fs::write(file, OTHERS).map(|()| file.to_owned());

    println!("smoke: the part is moved, and a file saved there");
    click_download(d, "/save-cut-tag")?;
    let file = part()?;
    let saved = std::fs::rename(&file, data.join("moved part")).and_then(|()| save(&file));
    others_file(d, kept, saved)?;

    println!("smoke: a file is written over the part");
    click_download(d, "/save-cut-tag")?;
    let saved = save(&part()?);
    others_file(d, kept, saved)?;

    println!("smoke: a file comes before the web view's");
    let (tell, told) = mpsc::channel();
    goc_desktop::smoke::when_named(move |file| {
        let _ = tell.send(std::fs::write(file, OTHERS).map(|()| file.to_owned()));
    });
    click_download(d, "/save-cut-tag")?;
    let saved = told.recv_timeout(WAIT).map_err(|e| e.to_string())?;
    others_file(d, kept, saved)
}

const OTHERS: &str = "another program's file";

/// Waits for the failure, and sees what became of the other program's file.
fn others_file(
    d: &Driver,
    kept: &[std::path::PathBuf],
    saved: std::io::Result<std::path::PathBuf>,
) -> Result<(), String> {
    eventually("the failure is reported", || boxes(d) == 1)?;
    close_box(d);
    eventually("and that can be closed", || boxes(d) == 0)?;
    match saved {
        Err(e) => println!("smoke: the system did not let another program do that: {e}"),
        Ok(file) => {
            log_ends(d, MAY_BE_THERE)?;
            let now = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
            if now == OTHERS {
                println!("smoke: the other program's file is where it was, and the box says so");
            } else if cfg!(windows) {
                println!("smoke: WebView2 wrote over the other program's file");
            } else {
                return Err(format!("the other program's file is now {now:?}"));
            }
        }
    }
    // WebView2 may have made one of its own with another name.
    remove_parts(d, kept)
}

/// Has the page ask, and go on with the answer in `window.__said`.
fn ask(d: &Driver, question: &str) {
    d.js(&format!(
        "window.__said = 'nothing'; setTimeout(() => {{ window.__said = String({question}); }}, 0); 0"
    ));
    thread::sleep(Duration::from_secs(1));
}

/// A page that asks waits for a person, so it answers nothing meanwhile.
fn is_asked(d: &Driver, what: &str) -> Result<(), String> {
    if !d.js("window.__said").is_null() {
        return Err(format!("{what}: {} without asking", d.js("window.__said")));
    }
    #[cfg(target_os = "macos")]
    if boxes(d) != 1 {
        return Err(format!("{what}: nothing is on the window"));
    }
    println!("smoke: {what}");
    Ok(())
}

fn said(d: &Driver, what: &str, answer: &str) -> Result<(), String> {
    d.until(what, "window.__said", &answer.into())
}

/// The browser's own questions, which a page may need before it deletes
/// anything.
fn questions(d: &Driver) -> Result<(), String> {
    let question =
        "confirm('Archive 3 contacts?\\n\\nThey can be restored from the <b>Archived</b> list.')";
    ask(d, question);
    is_asked(d, "a server's page can ask with confirm")?;
    screenshot("GOC_EXAMPLE_QUESTION_SCREENSHOT");
    answer(d, false);
    said(d, "Cancel is a no", "false")?;
    ask(d, question);
    is_asked(d, "it can ask again")?;
    answer(d, true);
    said(d, "OK is a yes", "true")?;
    ask(d, "alert('Saved.')");
    is_asked(d, "it can tell with alert")?;
    answer(d, true);
    said(d, "and goes on after OK", "undefined")?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn check_commit(sheet: bool, answer: &Value) -> Result<(), String> {
    if sheet {
        return Err("the sheet survived commit".into());
    }
    if answer != "false" {
        return Err("commit did not answer the old question with no".into());
    }
    Ok(())
}

/// What the shell itself decides, since it draws the question here.
#[cfg(target_os = "macos")]
fn mac_questions(d: &Driver) -> Result<(), String> {
    ask(
        d,
        "(() => { const f = document.createElement('iframe'); document.body.append(f); return f.contentWindow.confirm('From a frame'); })()",
    );
    said(d, "a frame is told no", "false")?;

    a_page_asks_and_tells(d)?;
    five_messages(d)?;
    // A slow switch can let the old page put up another sheet just before
    // commit. Exercise that order without depending on a slow machine.
    ask(d, "confirm('At commit?')");
    eventually("a sheet at commit", || sheet_says(d).contains("At commit?"))?;
    with_sheet(d, |_| goc_desktop::watch::commit()).ok_or("no commit callback")?;
    // Allow AppKit to finish taking the sheet off the window.
    thread::sleep(Duration::from_millis(500));
    let sheet = with_sheet(d, |sheet| sheet.is_some()).ok_or("no window after commit")?;
    let reply = d.js("window.__said");
    check_commit(sheet, &reply)?;
    // Negative controls for either half of dismissal going missing.
    if check_commit(true, &reply).is_ok() || check_commit(sheet, &Value::Null).is_ok() {
        return Err("a surviving sheet or missing reply went unnoticed".into());
    }
    // Also when the window takes its time, and the page can ask once more.
    for busy in [0, 5] {
        form_over_question(d, busy)?;
        d.js("document.getElementById('btn-app-form-close').click(); 0");
        d.holds("the server's page is back", ON_SERVER)?;
        servers_over_question(d, busy)?;
        d.js("document.querySelector('.profile button').click(); 0");
        d.holds("the server's page is back after that", ON_SERVER)?;
    }
    long_pause(d)?;
    slow_page_over_question(d)?;

    for (what, asks, name, times) in [
        ("tells", "alert", "OK", 10),
        ("asks", "confirm", "Cancel", 3),
    ] {
        on_and_on(d, what, asks, name, times)?;
    }
    println!("smoke: waiting until it may ask again");
    thread::sleep(Duration::from_secs(31));

    // The server goes away meanwhile.
    ask(d, "confirm('Still there?')");
    is_asked(d, "it can ask later")?;
    let port = goc_desktop::Desktop::of(&d.app).and_then(|desktop| desktop.local_port());
    let mut server = std::net::TcpStream::connect(("127.0.0.1", port.unwrap_or_default()))
        .map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut server, b"GET /crash HTTP/1.1\r\n\r\n")
        .map_err(|e| e.to_string())?;
    d.until(
        "a server that stops takes its question with it",
        VIEW,
        &"view-error".into(),
    )?;
    if boxes(d) != 0 {
        return Err("the question is still on the window".into());
    }
    d.js("document.getElementById('btn-retry').click(); 0");
    d.holds("retry starts it again", ON_SERVER)?;

    // A saved server, which is another copy of the example's.
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let second = data.join("second");
    std::fs::create_dir_all(&second).map_err(|e| e.to_string())?;
    let program = d.app.path().resource_dir().map_err(|e| e.to_string())?;
    let program = program.join("resources/bin/goc-example-server");
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|free| free.local_addr())
        .map_err(|e| e.to_string())?
        .port()
        .to_string();
    let command = |first: &str| {
        let mut command = std::process::Command::new(&program);
        command.arg(first).arg(&second);
        command.stdin(std::process::Stdio::piped());
        command
    };
    command("prepare").status().map_err(|e| e.to_string())?;
    // It stops when this lets go of its input.
    let mut server = command(&port).spawn().map_err(|e| e.to_string())?;
    let address = format!("http://127.0.0.1:{port}");
    // Stopped here, it says nothing about the other one.
    on_and_on(d, "asks once more", "confirm", "Cancel", 3)?;
    d.js("location.href = 'tauri://localhost/index.html?view=switcher'; 0");
    d.until("the list of servers opens", VIEW, &"view-switcher".into())?;
    d.js(&format!(
        "document.getElementById('btn-add').click();
         document.getElementById('input-url').value = '{address}';
         document.getElementById('input-name').value = 'Office';
         document.getElementById('btn-form-submit').click(); 0"
    ));
    d.until("a saved server opens", "location.origin", &address.into())?;
    ask(d, "confirm('Archive 3 contacts?')");
    is_asked(d, "its page can ask too")?;
    screenshot("GOC_EXAMPLE_REMOTE_SCREENSHOT");
    answer(d, true);
    said(d, "and gets its answer", "true")?;
    d.js("location.href = 'tauri://localhost/index.html?view=switcher'; 0");
    d.until(
        "the list of servers opens again",
        VIEW,
        &"view-switcher".into(),
    )?;
    d.js("document.querySelector('.profile button').click(); 0");
    d.holds("the local workspace opens again", ON_SERVER)?;
    drop(server.stdin.take());
    server.wait().map(|_| ()).map_err(|e| e.to_string())
}

/// A page as many are: it asks, and says so when nothing was done. A person clicks
/// about once a second, and must see all of it.
#[cfg(target_os = "macos")]
fn a_page_asks_and_tells(d: &Driver) -> Result<(), String> {
    d.js("window.__clicks = 0; window.__delete = () => { const n = ++window.__clicks; if (!confirm(`Delete row ${n}?`)) alert(`Row ${n} was not deleted.`); }; 0");
    for click in 1..=4 {
        d.js("setTimeout(window.__delete, 0); 0");
        press_when(d, &format!("Delete row {click}?"), "Cancel")?;
        press_when(d, &format!("Row {click} was not deleted."), "OK")?;
        thread::sleep(Duration::from_millis(700));
    }
    println!("smoke: Cancel and the message after it, four times in a row, are all shown");
    Ok(())
}

/// Several messages at once, and a question after them.
#[cfg(target_os = "macos")]
fn five_messages(d: &Driver) -> Result<(), String> {
    d.js("window.__said = 'nothing'; setTimeout(() => { for (let i = 1; i < 6; i++) alert(`Row ${i} has no name.`); window.__said = String(confirm('Save the others?')); }, 0); 0");
    for row in 1..=5 {
        press_when(d, &format!("Row {row} has no name."), "OK")?;
    }
    press_when(d, "Save the others?", "OK")?;
    said(d, "five messages in a row and a question are shown", "true")
}

/// Has the page ask, and ask again at once whatever it is told.
#[cfg(target_os = "macos")]
const STILL: &str = "
    window.__still = () => { if (!confirm('Still there?')) setTimeout(window.__still, 0); };
    setTimeout(() => { if (!confirm('Still there?')) window.__still(); }, 0); 0";

/// The window goes to a view of the shell's while a page asks. The app does
/// nothing else for `busy` seconds, as when macOS has to start a new process
/// for the view.
#[cfg(target_os = "macos")]
fn view_over_question(
    d: &Driver,
    what: &str,
    view: &str,
    busy: u64,
    open: impl FnOnce(&Driver) -> Result<(), String>,
) -> Result<(), String> {
    with_sheet(d, |_| goc_desktop::watch::take()).ok_or("no window")?;
    // Ask again synchronously when leaving answers the first question. The
    // page need not get another turn of its timer before navigation commits.
    d.js(STILL);
    eventually("a page is asking", || {
        sheet_says(d).contains("Still there?")
    })?;
    let start = Instant::now();
    open(d)?;
    if busy > 0 {
        d.app
            .run_on_main_thread(move || thread::sleep(Duration::from_secs(busy)))
            .map_err(|e| e.to_string())?;
    }
    d.until(&format!("{what} while a page asks"), VIEW, &view.into())?;
    question_is_gone(d, start, busy)?;
    let trace = with_sheet(d, |_| goc_desktop::watch::take()).ok_or("no question trace")?;
    if trace.arrivals != 1
        || trace.asked == 0
        || !trace
            .answers
            .iter()
            .copied()
            .eq((1..=trace.asked).map(|i| (i, false)))
    {
        return Err(format!(
            "{} arrivals, answers {:?}",
            trace.arrivals, trace.answers
        ));
    }
    if trace.sheets.is_empty()
        || trace
            .sheets
            .iter()
            .skip(1)
            .any(|at| at.duration_since(start) < Duration::from_secs(10))
    {
        return Err(format!(
            "unexpected sheets while leaving: {:?}",
            trace.sheets
        ));
    }
    println!(
        "smoke: answers {}, sheets {}, one arrival",
        trace.answers.len(),
        trace.sheets.len()
    );
    Ok(())
}

#[cfg(target_os = "macos")]
fn question_is_gone(d: &Driver, start: Instant, busy: u64) -> Result<(), String> {
    let took = start.elapsed().as_millis();
    if with_sheet(d, |sheet| sheet.is_some()) != Some(false) {
        return Err(format!("the question is still there after {took} ms"));
    }
    println!("smoke: that took {took} ms, and the question is gone");
    if took > u128::from(busy + 5) * 1000 {
        println!("smoke: slow page change ({took} ms), no sheet remains");
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn form_over_question(d: &Driver, busy: u64) -> Result<(), String> {
    view_over_question(d, "the form comes", "view-form", busy, |d| {
        goc_desktop::Desktop::of(&d.app)
            .ok_or("no desktop")?
            .choose_item("name")
    })
}

#[cfg(target_os = "macos")]
fn servers_over_question(d: &Driver, busy: u64) -> Result<(), String> {
    let what = "the list of servers comes";
    view_over_question(d, what, "view-switcher", busy, choose_switch)
}

#[cfg(target_os = "macos")]
pub static SAVES: AtomicUsize = AtomicUsize::new(0);

/// The old page asks twice. Its second question reaches the window after
/// the ten seconds, while the form is still on its way.
#[cfg(target_os = "macos")]
fn long_pause(d: &Driver) -> Result<(), String> {
    use goc_desktop::watch;
    with_sheet(d, |_| watch::take()).ok_or("no window")?;
    d.js("setTimeout(() => { if (!confirm('First?')) confirm('Again?'); }, 0); 0");
    eventually("the first question", || sheet_says(d).contains("First?"))?;
    with_sheet(d, |_| watch::pause_after_answer()).ok_or("no window")?;
    goc_desktop::Desktop::of(&d.app)
        .ok_or("no desktop")?
        .choose_item("name")?;
    eventually("the next question after the pause", || {
        sheet_says(d).contains("Again?")
    })?;
    answer(d, true);
    d.until("the form comes after one OK", VIEW, &"view-form".into())?;
    let trace = with_sheet(d, |_| watch::take()).ok_or("no trace")?;
    if trace.arrivals != 1 || trace.sheets.len() != 2 || trace.answers != [(1, false), (2, true)] {
        return Err(format!(
            "{} arrivals, answers {:?}",
            trace.arrivals, trace.answers
        ));
    }

    // A separate pause with a save already under way. Let the worker finish
    // while the main thread cannot yet display its reply.
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    let go = data.join("go-on");
    if go.exists() {
        std::fs::remove_file(&go).map_err(|e| e.to_string())?;
    }
    let before = SAVES.load(Ordering::SeqCst);
    fill_and_send(d, "slow", "hunter6");
    d.holds(
        "saving the text",
        "document.getElementById('btn-app-form-submit').textContent === 'Saving…'",
    )?;
    eventually("the app has the answer to save", || {
        SAVES.load(Ordering::SeqCst) > before
    })?;
    let (start, started) = mpsc::channel();
    d.app
        .run_on_main_thread(move || {
            let _ = start.send(());
            thread::sleep(Duration::from_secs(11));
        })
        .map_err(|e| e.to_string())?;
    started.recv_timeout(WAIT).map_err(|e| e.to_string())?;
    std::fs::write(go, "").map_err(|e| e.to_string())?;
    d.until(
        "the saved text comes back",
        "document.getElementById('app-form-done').textContent",
        &"Saved for <b>slow</b>.".into(),
    )?;
    d.js("document.getElementById('btn-app-form-close').click(); 0");
    d.holds("back after saving", ON_SERVER)?;
    if SAVES.load(Ordering::SeqCst) != before + 1
        || std::fs::read_to_string(data.join("named")).ok().as_deref() != Some("slow/hunter6")
    {
        return Err("expected one save with the text entered before the pause".into());
    }
    println!("smoke: the text was saved once across the pause");
    Ok(())
}

/// The next page is the server's, which takes 5 seconds to send it.
#[cfg(target_os = "macos")]
fn slow_page_over_question(d: &Driver) -> Result<(), String> {
    let start = Instant::now();
    d.js("window.open('/slow'); 0");
    d.js(STILL);
    d.holds(
        "a slow page comes while the old one asks",
        "location.pathname === '/slow'",
    )?;
    question_is_gone(d, start, 5)?;
    // No other page comes: a place in this one, and one that cannot be loaded.
    for path in ["/slow#there", "/no-answer"] {
        d.js(&format!("window.open('{path}'); 0"));
        // The web view mostly knows at once that nothing comes, but it can take it
        // a minute. The page need not wait that long.
        let start = Instant::now();
        thread::sleep(Duration::from_millis(1500));
        eventually(&format!("{path} is given up"), || {
            !is_loading(d) || start.elapsed() > Duration::from_secs(11)
        })?;
        println!("smoke: that took {} ms", start.elapsed().as_millis());
        ask(d, "confirm('Still here?')");
        is_asked(d, &format!("a page that stayed can ask after {path}"))?;
        answer(d, true);
        said(d, "and gets its answer", "true")?;
    }
    // One that comes only after 20 seconds, a little at a time.
    d.js("window.open('/very-slow'); 0");
    thread::sleep(Duration::from_secs(5));
    ask(d, "confirm('Still here?')");
    said(d, "a page that is being left is told no", "false")?;
    thread::sleep(Duration::from_secs(6));
    ask(d, "confirm('Still here?')");
    is_asked(d, "it can ask again if that takes long")?;
    answer(d, true);
    said(d, "and gets its answer", "true")?;
    d.holds(
        "the next page still comes",
        "location.pathname === '/very-slow'",
    )
}

/// If the web view is on its way to another page, as it says itself.
#[cfg(target_os = "macos")]
fn is_loading(d: &Driver) -> bool {
    use objc2::{msg_send, runtime::AnyObject};
    let (tell, told) = mpsc::channel();
    if let Some(win) = d.app.get_webview_window("main") {
        let _ = win.with_webview(move |webview| {
            // SAFETY: WebKit's own object, on the main thread.
            let loading: bool =
                unsafe { msg_send![&*webview.inner().cast::<AnyObject>(), isLoading] };
            let _ = tell.send(loading);
        });
    }
    // No answer is not a "no".
    told.recv_timeout(Duration::from_secs(5)).unwrap_or(true)
}

/// Chooses it in the menu bar, as a person does.
#[cfg(target_os = "macos")]
fn choose_switch(d: &Driver) -> Result<(), String> {
    let (tell, told) = mpsc::channel();
    d.app
        .run_on_main_thread(move || {
            let main = objc2::MainThreadMarker::new().expect("the main thread");
            let title = objc2_foundation::NSString::from_str(SWITCH);
            let bar = objc2_app_kit::NSApplication::sharedApplication(main).mainMenu();
            let menus = bar.map(|bar| bar.itemArray().to_vec()).unwrap_or_default();
            let found = menus.iter().filter_map(|item| item.submenu()).any(|menu| {
                let at = menu.indexOfItemWithTitle(&title);
                if at >= 0 {
                    menu.performActionForItemAtIndex(at);
                }
                at >= 0
            });
            let _ = tell.send(found);
        })
        .map_err(|e| e.to_string())?;
    match told.recv_timeout(WAIT) {
        Ok(true) => Ok(()),
        _ => Err("no such item in the menu bar".into()),
    }
}

/// A page that asks or tells for ever. It is stopped after `times`, the person is
/// told so, and only then is it answered without them.
#[cfg(target_os = "macos")]
fn on_and_on(d: &Driver, what: &str, asks: &str, name: &str, times: u32) -> Result<(), String> {
    thread::sleep(Duration::from_secs(1));
    d.js(&format!(
        "window.__asked = 0; window.__again = () => {{ if (window.__asked++ < 30) {{ {asks}(`Number ${{window.__asked}}.`); setTimeout(window.__again, 0); }} }}; setTimeout(window.__again, 0); 0"
    ));
    for i in 1..=times {
        press_when(d, &format!("Number {i}."), name)?;
    }
    eventually("the person is told that the page is stopped", || {
        sheet_says(d).contains("This page showed too many messages in a row.")
    })?;
    if asks == "confirm" {
        screenshot("GOC_EXAMPLE_STOPPED_SCREENSHOT");
    }
    d.until("the page goes on meanwhile", "window.__asked", &31.into())?;
    press_when(d, "it can ask again.", "OK")?;
    ask(d, "confirm('Now?')");
    said(d, "it is told no for a while", "false")?;
    if boxes(d) != 0 {
        return Err("something is on the window".into());
    }
    println!("smoke: a page that {what} for ever is stopped after {times} times");
    if asks == "alert" {
        println!("smoke: waiting until it may tell again");
        thread::sleep(Duration::from_secs(30));
    }
    Ok(())
}

/// Presses the button once the message on the window says `text`.
#[cfg(target_os = "macos")]
fn press_when(d: &Driver, text: &str, name: &str) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !sheet_says(d).contains(text) {
        if Instant::now() > deadline {
            return Err(format!("not shown: {text} But: {:?}", sheet_says(d)));
        }
        thread::sleep(Duration::from_millis(50));
    }
    answer(d, name == "OK");
    Ok(())
}

/// All the text of the message on the window.
#[cfg(target_os = "macos")]
fn sheet_says(d: &Driver) -> String {
    fn texts(view: &objc2_app_kit::NSView, found: &mut Vec<String>) {
        for view in &view.subviews() {
            if let Some(field) = view.downcast_ref::<objc2_app_kit::NSTextField>() {
                found.push(field.stringValue().to_string());
            }
            texts(&view, found);
        }
    }
    with_sheet(d, |sheet| {
        let mut found = vec![];
        if let Some(content) = sheet.and_then(|sheet| sheet.contentView()) {
            texts(&content, &mut found);
        }
        found.join("\n")
    })
    .unwrap_or_default()
}

/// Quits while a page's question is open. `smoke.sh` says how long that may take.
#[cfg(target_os = "macos")]
fn run_question(d: &Driver) -> Result<&'static str, String> {
    d.holds("the bundled server is shown", ON_SERVER)?;
    mac_questions(d)?;
    ask(d, "confirm('Quit now?')");
    is_asked(d, "a question is open")?;
    note_quit(d)?;
    Ok(PASSED)
}

/// Quits while a message box is open. `smoke.sh` says how long that may take.
fn run_box(d: &Driver) -> Result<&'static str, String> {
    d.holds("the bundled server is shown", ON_SERVER)?;
    for which in 1..=2 {
        click_download(d, &format!("/save-broken?{which}"))?;
        thread::sleep(Duration::from_millis(500));
    }
    eventually("a message box is open, and one more waits", || {
        boxes(d) == 1
    })?;
    for file in download_files(d)? {
        std::fs::remove_file(file).map_err(|e| e.to_string())?;
    }
    note_quit(d)?;
    Ok(PASSED)
}

/// Quits while downloads are under way and the folder is slow to answer.
/// `smoke.sh` says how long quitting may take.
fn run_downloads(d: &Driver, count: usize) -> Result<&'static str, String> {
    d.holds("the bundled server is shown", ON_SERVER)?;
    // WebKit on Linux has a second file for each, with another ending.
    let long = |file: &std::path::PathBuf| {
        let name = download_name(file);
        name.starts_with("goc example long") && name.ends_with(".csv")
    };
    let asked = goc_desktop::smoke::slow_folder(Duration::from_secs(30));
    for which in 1..=count {
        click_download(d, &format!("/save-long?{which}"))?;
        eventually("a download is under way", || {
            download_files(d).is_ok_and(|files| files.iter().filter(|f| long(f)).count() == which)
        })?;
    }
    for file in download_files(d)? {
        println!(
            "smoke: while it runs it is called {:?}",
            download_name(&file)
        );
    }
    // And with one that has failed and is being looked into.
    if cfg!(target_os = "macos") && count > 1 {
        click_download(d, "/save-cut-tag")?;
        asked.recv_timeout(WAIT).map_err(|e| e.to_string())?;
    }
    note_quit(d)?;
    Ok(PASSED)
}

fn note_quit(d: &Driver) -> Result<(), String> {
    let data = d.app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::write(data.join("quit-asked"), "").map_err(|e| e.to_string())
}

/// Presses OK or Cancel of the page's question. The browser part draws it
/// inside the window on Linux and Windows, so there it is done with the keys.
#[cfg(target_os = "linux")]
fn answer(d: &Driver, yes: bool) {
    let title = d.app.package_info().name.clone();
    let found = xdotool(&["search", "--onlyvisible", "--name", &title]);
    if let Some(id) = found.lines().next() {
        let key = if yes { "Return" } else { "Escape" };
        xdotool(&["windowfocus", "--sync", id, "key", key]);
    }
}

#[cfg(target_os = "macos")]
fn answer(d: &Driver, yes: bool) {
    with_sheet(d, move |sheet| {
        let content = sheet.and_then(|sheet| sheet.contentView());
        let name = if yes { "OK" } else { "Cancel" };
        if let Some(button) = content.and_then(|view| button(&view, name)) {
            unsafe { button.performClick(None) };
        }
    });
}

#[cfg(target_os = "macos")]
fn button(
    view: &objc2_app_kit::NSView,
    name: &str,
) -> Option<objc2::rc::Retained<objc2_app_kit::NSButton>> {
    view.subviews().iter().find_map(|view| {
        let found = view.downcast_ref::<objc2_app_kit::NSButton>();
        match found.filter(|b| b.title().to_string() == name) {
            Some(found) => Some(objc2::Message::retain(found)),
            None => button(&view, name),
        }
    })
}

#[cfg(windows)]
fn answer(d: &Driver, yes: bool) {
    press(d, yes);
}

#[cfg(not(target_os = "macos"))]
const BOX: &str = "Download failed";

/// How many message boxes are open.
#[cfg(target_os = "linux")]
fn boxes(_: &Driver) -> usize {
    xdotool(&["search", "--onlyvisible", "--name", BOX])
        .lines()
        .count()
}

#[cfg(target_os = "linux")]
fn close_box(_: &Driver) {
    let found = xdotool(&["search", "--onlyvisible", "--name", BOX]);
    if let Some(id) = found.lines().next() {
        xdotool(&["windowfocus", "--sync", id, "key", "Return"]);
    }
}

#[cfg(target_os = "linux")]
fn xdotool(args: &[&str]) -> String {
    let out = std::process::Command::new("xdotool").args(args).output();
    let out = out.expect("the smoke test needs xdotool");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Does something with the message on the window, on the only thread that may.
#[cfg(target_os = "macos")]
fn with_sheet<T: Send + 'static>(
    d: &Driver,
    then: impl FnOnce(Option<&objc2_app_kit::NSWindow>) -> T + Send + 'static,
) -> Option<T> {
    let (tell, told) = mpsc::channel();
    let win = d.app.get_webview_window("main")?;
    let main = win.clone();
    win.run_on_main_thread(move || {
        let Ok(window) = main.ns_window() else { return };
        let window: &objc2_app_kit::NSWindow = unsafe { &*window.cast() };
        let _ = tell.send(then(window.attachedSheet().as_deref()));
    })
    .ok()?;
    told.recv_timeout(Duration::from_secs(5)).ok()
}

#[cfg(target_os = "macos")]
fn boxes(d: &Driver) -> usize {
    with_sheet(d, |sheet| sheet.is_some()).map_or(0, usize::from)
}

#[cfg(target_os = "macos")]
fn close_box(d: &Driver) {
    with_sheet(d, |sheet| {
        if let Some(ok) = sheet.and_then(|sheet| sheet.defaultButtonCell()) {
            unsafe { ok.performClick(None) };
        }
    });
}

/// The windows of that name, of any program: `smoke.sh` runs one at a time.
#[cfg(windows)]
fn box_windows() -> Vec<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowExW;
    let name: Vec<u16> = BOX.encode_utf16().chain([0]).collect();
    let mut found = vec![];
    let mut last = std::ptr::null_mut();
    loop {
        let none = std::ptr::null_mut();
        last = unsafe { FindWindowExW(none, last, std::ptr::null(), name.as_ptr()) };
        if last.is_null() {
            return found;
        }
        found.push(last);
    }
}

#[cfg(windows)]
fn boxes(_: &Driver) -> usize {
    box_windows().len()
}

#[cfg(windows)]
fn close_box(_: &Driver) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    for window in box_windows() {
        unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
    }
}

/// Runs it, but does not wait for ever: macOS may be asking a person, who is not
/// there, whether Finder may be asked.
fn answer_of(
    ask: &mut std::process::Command,
    limit: Duration,
) -> Result<std::process::Output, String> {
    use std::process::Stdio;
    ask.stdin(Stdio::null());
    ask.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut asked = ask.spawn().map_err(|e| e.to_string())?;
    let deadline = Instant::now() + limit;
    while asked.try_wait().map_err(|e| e.to_string())?.is_none() {
        if Instant::now() > deadline {
            let _ = asked.kill();
            let _ = asked.wait();
            return Err(if cfg!(target_os = "macos") {
                "Finder did not say which file it shows. Allow the program that runs this test to control Finder, in System Settings > Privacy & Security > Automation, then run it again."
            } else {
                "Explorer did not say which file it shows"
            }
            .into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    asked.wait_with_output().map_err(|e| e.to_string())
}

/// Finder and Explorer say which file they show. Linux only opens the folder.
fn shown_in_its_folder(file: &std::path::Path) -> Result<(), String> {
    let mut ask = if cfg!(target_os = "macos") {
        let mut ask = std::process::Command::new("osascript");
        ask.args([
            "-e",
            "tell application \"Finder\" to get POSIX path of (selection as alias)",
        ]);
        ask
    } else if cfg!(windows) {
        let mut ask = powershell();
        ask.args(["-NoProfile", "-Command", "[Console]::OutputEncoding = [Text.Encoding]::UTF8; (New-Object -ComObject Shell.Application).Windows() | ForEach-Object { $_.Document.SelectedItems() | ForEach-Object { $_.Path } }"]);
        ask
    } else {
        return Ok(());
    };
    let deadline = Instant::now() + WAIT;
    loop {
        let out = answer_of(&mut ask, Duration::from_secs(20))?;
        let said = String::from_utf8_lossy(&out.stdout);
        if said.lines().any(|line| std::path::Path::new(line) == file) {
            println!("smoke: and is shown there");
            return Ok(());
        }
        if Instant::now() > deadline {
            let why = String::from_utf8_lossy(&out.stderr);
            return Err(format!("{} is not shown: {said} {why}", file.display()));
        }
        thread::sleep(Duration::from_millis(500));
    }
}

/// What the Dock does to quit an app, or macOS when it shuts down. It comes in
/// an event of its own: done right here, in the middle of one of Tauri's, it
/// would wait for that to end.
#[cfg(target_os = "macos")]
fn quit_from_the_dock(app: &AppHandle) {
    use objc2::{msg_send, runtime::AnyObject, sel};
    let _ = app.run_on_main_thread(|| {
        let here = objc2_app_kit::NSApplication::sharedApplication(
            objc2::MainThreadMarker::new().expect("the main thread"),
        );
        let nothing = None::<&AnyObject>;
        let _: () = unsafe {
            msg_send![&here, performSelectorOnMainThread: sel!(terminate:), withObject: nothing, waitUntilDone: false]
        };
    });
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
    let shows = |what, text: &str| {
        let text = serde_json::to_string(text).unwrap_or_default();
        let error = "document.getElementById('error')";
        d.holds(
            what,
            &format!("{error}.textContent === {text} + ' See ' + {log} + '.' && !{error}.children.length"),
        )
    };
    let retry = "document.getElementById('btn-retry').click(); 0";
    let fail_with = |why: &str| {
        std::fs::write(data.join("prepare-badly"), why).map_err(|e| e.to_string())?;
        d.js(retry);
        Ok::<_, String>(())
    };
    d.until("a step that fails is reported", VIEW, &"view-error".into())?;
    shows(
        "in its own words, with where the log is",
        "The example's data is from a newer version. Install that one, then press Retry.",
    )?;
    screenshot("GOC_EXAMPLE_STEP_SCREENSHOT");
    let markup = "<b>Not</b> <a href=\"https://example.org\">a link</a>";
    fail_with(markup)?;
    shows("as text, whatever it is", markup)?;
    fail_with("two\nlines")?;
    d.holds(
        "but not if it is more than a line",
        &format!("(t => t.startsWith('Could not get GoC Example ready (') && t.endsWith(' See ' + {log} + '.'))(document.getElementById('error').textContent)"),
    )?;
    std::fs::remove_file(data.join("prepare-badly")).map_err(|e| e.to_string())?;
    d.js(retry);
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
