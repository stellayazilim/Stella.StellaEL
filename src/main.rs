use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::fs;

fn main() {

    let listener = TcpListener::bind("127.0.0.1:8081").unwrap();

    for stream in listener.incoming() {
        if let Ok(mut s) = stream {
            handle(&mut s);
        }
    }
}

fn handle(stream: &mut TcpStream) {
    let mut buf = [0; 2048];
    let _ = stream.read(&mut buf);
    let req = String::from_utf8_lossy(&buf);

    println!("REQUEST: {}", req.lines().next().unwrap_or(""));

    let path = req.split_whitespace().nth(1).unwrap_or("/");
    println!("{}", path);
    let full_path = if path == "/" {
        "playground/index.html".to_string()
    } else {
        format!("playground{}", path)
    };


    if let Ok(bytes) = fs::read(&full_path) {
        let mime = mime_of(&full_path);
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\n\r\n",
            mime,
            bytes.len()
        );
        let _ = stream.write(header.as_bytes());
        let _ = stream.write(&bytes);
    } else {
        let body = format!("NOT FOUND: {}", full_path);
        let res = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write(res.as_bytes());
    }
}

fn mime_of(p: &str) -> &'static str {
    if p.ends_with(".html") { "text/html" }
    else if p.ends_with(".js") { "application/javascript" }
    else if p.ends_with(".wasm") { "application/wasm" }
    else if p.ends_with(".css") { "text/css" }
    else { "application/octet-stream" }
}
