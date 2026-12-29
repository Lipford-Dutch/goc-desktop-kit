//! The example app's server: one page, on 127.0.0.1, with nothing but the
//! standard library. `stage.sh` compiles it into the app's resources.

use std::io::{Read, Write};
use std::net::TcpListener;

const PAGE: &str = "<!DOCTYPE html><html lang=\"en\"><head><title>Example server</title></head>\
<body style=\"font-family: system-ui; margin: 3rem\"><h1>It works</h1>\
<p>This page comes from the server inside the app.</p>\
<p><a id=\"out\" href=\"https://example.com/\" target=\"_blank\">An outside link</a></p></body></html>";

fn main() {
    let port = std::env::args().nth(1).expect("usage: goc-example-server <port>");
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).expect("cannot listen");
    println!("listening on {port}");
    // Stops when its input closes, as the shell asks it to on every system.
    std::thread::spawn(|| {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        println!("stopping");
        std::process::exit(0);
    });
    for mut stream in listener.incoming().flatten() {
        std::thread::spawn(move || {
            let mut request = [0u8; 2048];
            let n = stream.read(&mut request).unwrap_or(0);
            // For the smoke test: end as a crash would.
            if request[..n].starts_with(b"GET /crash ") {
                std::process::exit(9);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{PAGE}",
                PAGE.len()
            );
        });
    }
}
