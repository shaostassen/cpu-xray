use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use xray_core::HardwareProfile;
use xray_core::cache::ReplacementPolicy;
use xray_core::prefetch::PrefetchMode;

use crate::export::{run_probe_query, sim_inspection_to_json};

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|s| s.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn send_response(stream: &mut TcpStream, status: &str, ctype: &str, body: &[u8]) {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body);
}

fn parse_query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|&(k, _)| k == key)
        .map(|(_, v)| v)
}

fn handle_api_probe(stream: &mut TcpStream, query: &str) {
    let profile = match parse_query_param(query, "profile") {
        Some("x86_server_approx") => HardwareProfile::X86_SERVER_APPROX,
        _ => HardwareProfile::M2_APPROX,
    };
    let ws_kb = parse_query_param(query, "ws_kb")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(64);
    let stride = parse_query_param(query, "stride")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(64);
    let policy = match parse_query_param(query, "policy") {
        Some("lru") => ReplacementPolicy::Lru,
        _ => ReplacementPolicy::TreePlru,
    };
    let prefetch = match parse_query_param(query, "prefetch") {
        Some("disabled") => PrefetchMode::Disabled,
        Some("next_line") => PrefetchMode::NextLine,
        Some("stride") => PrefetchMode::Stride,
        _ => PrefetchMode::NextLineAndStride,
    };
    let dependent = matches!(parse_query_param(query, "dependent"), Some("1" | "true"));

    match run_probe_query(&profile, ws_kb, stride, policy, prefetch, dependent) {
        Ok(insp) => {
            let body = sim_inspection_to_json(&insp);
            send_response(stream, "200 OK", "application/json; charset=utf-8", body.as_bytes());
        }
        Err(err) => {
            let body = format!("{{\"error\":\"{err}\"}}");
            send_response(stream, "400 Bad Request", "application/json; charset=utf-8", body.as_bytes());
        }
    }
}

fn handle_client(mut stream: TcpStream, dist_dir: &Path) {
    let mut buf = [0u8; 4096];
    let Ok(n) = stream.read(&mut buf) else {
        return;
    };
    let req = String::from_utf8_lossy(&buf[..n]);
    let Some(first_line) = req.lines().next() else {
        return;
    };
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    if method != "GET" {
        send_response(&mut stream, "405 Method Not Allowed", "text/plain", b"method not allowed");
        return;
    }

    let (path_part, query_part) = raw_target.split_once('?').unwrap_or((raw_target, ""));
    if path_part == "/api/probe" {
        handle_api_probe(&mut stream, query_part);
        return;
    }

    let rel = path_part.trim_start_matches('/');
    let candidate = if rel.is_empty() {
        dist_dir.join("index.html")
    } else {
        let mut p = PathBuf::from(dist_dir);
        for seg in Path::new(rel).components() {
            if let std::path::Component::Normal(c) = seg {
                p.push(c);
            }
        }
        p
    };

    let target = if candidate.is_file() {
        candidate
    } else {
        dist_dir.join("index.html")
    };

    match fs::read(&target) {
        Ok(bytes) => send_response(&mut stream, "200 OK", content_type(&target), &bytes),
        Err(_) => send_response(
            &mut stream,
            "404 Not Found",
            "text/plain",
            b"not found (run pnpm build in web/ first)",
        ),
    }
}

pub fn serve(dist_dir: &Path, port: u16) -> Result<(), String> {
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr).map_err(|e| format!("bind {addr}: {e}"))?;
    println!("xray-serve listening on http://{addr} (root={})", dist_dir.display());
    for stream in listener.incoming() {
        match stream {
            Ok(s) => handle_client(s, dist_dir),
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
    Ok(())
}
