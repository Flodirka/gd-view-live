//! A loopback file server for pages that the bench builds itself: files from
//! one folder, plus generated documents by path.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;

pub type Generated = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Serve `root` and `generated` on a free loopback port; returns the port.
/// `generated` answers a path (without the query) with an HTML document.
pub fn start(root: PathBuf, generated: Generated) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            let generated = Arc::clone(&generated);
            std::thread::spawn(move || answer(stream, &root, &generated));
        }
    });
    port
}

fn answer(mut stream: TcpStream, root: &std::path::Path, generated: &Generated) {
    let mut line = String::new();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    if reader.read_line(&mut line).is_err() {
        return;
    }
    loop {
        let mut header = String::new();
        match reader.read_line(&mut header) {
            Ok(0) | Err(_) => break,
            Ok(_) if header == "\r\n" => break,
            Ok(_) => {}
        }
    }
    let target = line.split_whitespace().nth(1).unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");
    let (status, kind, body) = match generated(path) {
        Some(page) => ("200 OK", "text/html; charset=utf-8", page.into_bytes()),
        None => {
            let relative = path.trim_start_matches('/');
            let file = root.join(relative);
            match (relative.contains(".."), std::fs::read(&file)) {
                (false, Ok(bytes)) => ("200 OK", content_type(relative), bytes),
                _ => ("404 Not Found", "text/plain", Vec::new()),
            }
        }
    };
    let head = format!(
        "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

fn content_type(path: &str) -> &'static str {
    let types: HashMap<&str, &str> = [
        ("html", "text/html; charset=utf-8"),
        ("js", "text/javascript; charset=utf-8"),
        ("css", "text/css"),
        ("json", "application/json"),
        ("svg", "image/svg+xml"),
    ]
    .into_iter()
    .collect();
    let extension = path.rsplit('.').next().unwrap_or("");
    types
        .get(extension)
        .copied()
        .unwrap_or("application/octet-stream")
}
