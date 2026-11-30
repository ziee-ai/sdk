//! A benign TCP peer used by the test harness's port-claim measurement tests.
//!
//! It implements exactly the spawn contract the harness exercises: read the
//! port from the rendered `--config-file`, bind `127.0.0.1:<port>` and answer
//! HTTP 200 on EVERY path (the readiness poll accepts any 200), staying up
//! until it is killed (SIGKILL/SIGTERM). It never performs the app's owner
//! creation, so it can never 409/403 — which is exactly why a readiness alias is
//! observable through it: a poll that is answered by a FOREIGN peer on the same
//! port still looks healthy.
//!
//! Modes:
//!   * `--config-file <path>` — port from the first `port: <n>` YAML line.
//!   * `--hold <port>`        — port from the command line; used as the
//!     "foreign concurrent binary", held ahead of (or alongside) the harness
//!     child so the pick-to-bind window is reproduced deterministically.
//!
//! Observability contract (the harness-visible evidence):
//!   * bind failure  → `BIND-FAILED <err>` on stderr, exit 1 — the same exit-1
//!     a real server produces when its bind fails;
//!   * bind success  → `READY port=<port>` on stdout, then serve until killed.
//!
//! Kept deliberately dumb: one request read per connection, a fixed 200 body
//! with `Connection: close`, a single accept loop, no thread pool, no async.

use std::env;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::exit;

const RESPONSE: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";

/// Minimal YAML port lookup: the first line matching `^\s*port:\s*(\d+)`.
fn port_from_config(path: &str) -> Option<u16> {
    let content = std::fs::read_to_string(path).ok()?;
    for line in content.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("port:") {
            if let Ok(p) = rest.trim().parse::<u16>() {
                return Some(p);
            }
        }
    }
    None
}

fn serve(listener: TcpListener) -> ! {
    // Serves until an accept error ends the loop; the normal exit is SIGKILL
    // from the harness's `Child::kill` (or SIGTERM), so nothing here needs a
    // shutdown path.
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { break };
        let mut request = [0u8; 2048];
        let _ = stream.read(&mut request);
        let _ = stream.write_all(RESPONSE);
        let _ = stream.flush();
    }
    exit(0);
}

fn main() {
    let mut args = env::args().skip(1);
    let mut port: Option<u16> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config-file" => {
                let path = args.next().expect("--config-file <path>");
                match port_from_config(&path) {
                    Some(p) => port = Some(p),
                    None => {
                        eprintln!("BIND-FAILED no `port:` line in config {path}");
                        exit(1);
                    }
                }
            }
            "--hold" => match args.next().and_then(|p| p.parse::<u16>().ok()) {
                Some(p) => port = Some(p),
                None => {
                    eprintln!("BIND-FAILED invalid --hold <port>");
                    exit(1);
                }
            },
            other => {
                eprintln!("BIND-FAILED unknown argument {other}");
                exit(1);
            }
        }
    }

    let Some(port) = port else {
        eprintln!("BIND-FAILED no port source (need --config-file <path> or --hold <port>)");
        exit(1);
    };

    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("BIND-FAILED {e}");
            exit(1);
        }
    };

    println!("READY port={port}");
    serve(listener);
}
