//! The example app's server: a few pages on 127.0.0.1, with nothing but the
//! standard library. `stage.sh` compiles it into the app's resources.
//!
//! goc-example-server <port> <data folder>
//! goc-example-server prepare <data folder>
//! goc-example-server version
//!
//! It stops when 127.0.0.1 at the port in GOC_EXAMPLE_CONTROL is asked for
//! `/stop?token=` and the token there ("<port> <token>"), or without that
//! when its input closes.
//!
//! `/job/start` begins a job that never ends by itself. Asked to stop, the
//! server hands it back; the next start finishes it. A server that is killed
//! hands nothing back, and `/job` then says "lost".

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

const PAGE: &str = "<!DOCTYPE html><html lang=\"en\"><head><title>Example server</title></head>\
<body style=\"font-family: system-ui; margin: 3rem\"><h1>It works</h1>\
<p>This page comes from the server inside the app.</p>\
<p><a id=\"out\" href=\"https://example.com/\" target=\"_blank\">An outside link</a></p></body></html>";

/// What the app has done before every start of the server. For the smoke test
/// it can also fail, or take for ever.
fn prepare(data: PathBuf) {
    println!("preparing");
    if data.join("prepare-slowly").exists() {
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
    // For the smoke test: fail, with what the file holds as the reason.
    if let Ok(why) = std::fs::read_to_string(data.join("prepare-badly")) {
        println!("no such table");
        if let Some(says) = std::env::var_os("GOC_STEP_SAYS") {
            std::fs::write(says, why).expect("cannot say why");
        }
        std::process::exit(3);
    }
    std::fs::write(data.join("prepared"), "").expect("cannot prepare");
}

struct Job(PathBuf);

impl Job {
    fn state(&self) -> String {
        std::fs::read_to_string(&self.0).unwrap_or_else(|_| "none".into())
    }

    /// Moves the job on, if it is where that begins.
    fn step(&self, from: &str, to: &str) {
        if self.state() == from {
            std::fs::write(&self.0, to).expect("cannot save the job");
        }
    }
}

fn stop(job: &Job) -> ! {
    job.step("running", "handed back");
    println!("stopping");
    // For the smoke test: take a while over it.
    if job.0.with_file_name("slow").exists() {
        std::thread::sleep(std::time::Duration::from_secs(3));
    }
    std::process::exit(0);
}

fn listen(port: &str) -> TcpListener {
    TcpListener::bind(format!("127.0.0.1:{port}")).expect("cannot listen")
}

fn request(stream: &mut TcpStream) -> String {
    let mut request = [0u8; 2048];
    let n = stream.read(&mut request).unwrap_or(0);
    let request = String::from_utf8_lossy(&request[..n]).into_owned();
    request.split(' ').nth(1).unwrap_or_default().into()
}

fn reply(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// A file to save. Its last part comes `seconds` after the first, and breaks
/// the rules of HTTP if it is `broken`.
fn save_as(stream: &mut TcpStream, name: &str, seconds: u64, broken: bool) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{name}\"\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n2\r\na \r\n"
    );
    let _ = stream.flush();
    std::thread::sleep(std::time::Duration::from_secs(seconds));
    let last = if broken {
        "no number\r\n"
    } else {
        "4\r\nfile\r\n0\r\n\r\n"
    };
    let _ = stream.write_all(last.as_bytes());
}

/// A download whose connection is lost before all of it is there. With a `tag`
/// the web view on Windows keeps the part, to go on from there.
fn cut_off(stream: &mut TcpStream, tag: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"goc example cut off.csv\"\r\n{tag}Content-Length: 1000\r\nConnection: close\r\n\r\n"
    );
    let _ = stream.write_all(&[b'a'; 500]);
    let _ = stream.flush();
    std::thread::sleep(std::time::Duration::from_secs(2));
}

/// The first time it is cut off, and then it is all there.
fn cut_off_once(stream: &mut TcpStream) {
    static CUT: AtomicBool = AtomicBool::new(false);
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"goc example cut once.csv\"\r\nContent-Length: 6\r\nConnection: close\r\n\r\na "
    );
    let _ = stream.flush();
    std::thread::sleep(std::time::Duration::from_secs(1));
    if CUT.swap(true, Ordering::SeqCst) {
        let _ = stream.write_all(b"file");
    }
}

/// For the check that kills the app: a list of what runs then shows this name
/// and nothing of the program or its folder, as with Puma.
#[cfg(unix)]
fn take_another_name(port: &str, data: &str) {
    use std::os::unix::process::CommandExt;
    const NAME: &str = "goc (tcp://127.0.0.1) [example]";
    if std::env::var_os("GOC_EXAMPLE_RENAMED").is_none()
        || std::env::args().next().as_deref() == Some(NAME)
    {
        return;
    }
    let program = std::env::current_exe().expect("no program");
    let failed = std::process::Command::new(program)
        .arg0(NAME)
        .args([port, data])
        .exec();
    panic!("{failed}");
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("version") {
        return println!("{}", env!("GOC_EXAMPLE_VERSION"));
    }
    let mut args = std::env::args().skip(1);
    let (Some(port), Some(data)) = (args.next(), args.next()) else {
        panic!("usage: goc-example-server <port> <data folder>");
    };
    #[cfg(unix)]
    take_another_name(&port, &data);
    if port == "prepare" {
        return prepare(data.into());
    }
    let prepared = PathBuf::from(&data).join("prepared");
    std::fs::remove_file(prepared).expect("the server started before it was prepared for");
    let job = || Job(PathBuf::from(&data).join("job"));
    job().step("running", "lost");
    job().step("handed back", "done");
    let listener = listen(&port);
    println!("listening on {port}");

    let stopper = job();
    match std::env::var("GOC_EXAMPLE_CONTROL") {
        Ok(control) => {
            let (port, token) = control.split_once(' ').expect("<port> <token>");
            let (control, path) = (listen(port), format!("/stop?token={token}"));
            std::thread::spawn(move || {
                for mut stream in control.incoming().flatten() {
                    if request(&mut stream) == path {
                        reply(&mut stream, "200 OK", "stopping");
                        stop(&stopper);
                    }
                    reply(&mut stream, "403 Forbidden", "no");
                }
            });
        }
        Err(_) => {
            std::thread::spawn(move || {
                let _ = std::io::stdin().read_to_end(&mut Vec::new());
                stop(&stopper);
            });
        }
    }

    for mut stream in listener.incoming().flatten() {
        let job = job();
        std::thread::spawn(move || match request(&mut stream).as_str() {
            // For the smoke test: end as a crash would.
            "/crash" => std::process::exit(9),
            "/job/start" => {
                std::fs::write(&job.0, "running").expect("cannot save the job");
                reply(&mut stream, "200 OK", "running");
            }
            "/job" => reply(&mut stream, "200 OK", &job.state()),
            // For the smoke test: files to save.
            "/save" => save_as(&mut stream, "goc example v1.2.pdf", 0, false),
            "/save-slowly?1" | "/save-slowly?2" => {
                save_as(&mut stream, "goc example at once.csv", 6, false)
            }
            "/save-broken?1" | "/save-broken?2" => {
                save_as(&mut stream, "goc example contacts & notes.csv", 4, true)
            }
            "/save-cut" => cut_off(&mut stream, ""),
            "/save-cut-tag" => cut_off(&mut stream, "ETag: \"1\"\r\nAccept-Ranges: bytes\r\n"),
            path if path.starts_with("/save-long?") => {
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"goc example long.csv\"\r\nContent-Length: 2000\r\nConnection: close\r\n\r\n{}",
                    // Before it has 512 bytes, WebKit on Linux makes no file.
                    "a".repeat(1000)
                );
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
            "/save-cut-once" => cut_off_once(&mut stream),
            "/no-answer" => {}
            "/slow" => {
                std::thread::sleep(std::time::Duration::from_secs(5));
                reply(&mut stream, "200 OK", PAGE);
            }
            // Sends something every second, so nobody can say it hangs.
            "/very-slow" => {
                let _ = write!(stream, "HTTP/1.1 200 OK\r\n");
                for n in 1..=20 {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                    let _ = write!(stream, "X-Still-Here: {n}\r\n");
                }
                let _ = write!(
                    stream,
                    "Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                    PAGE.len()
                );
            }
            _ => reply(&mut stream, "200 OK", PAGE),
        });
    }
}
