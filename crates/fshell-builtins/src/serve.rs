// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `serve`: serve the current directory over HTTP
//! until interrupted.
//!
//! It listens on the loopback interface unless an address is given, and
//! never serves a dotfile or anything that resolves outside the directory.

use fshell_core::span::Span;
use fshell_core::{Diagnostic, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream};
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_REQUEST_HEAD: usize = 16 * 1024;

fn port(value: &Val) -> Option<Val> {
    let number = match value {
        Val::Int(number) => *number,
        Val::String(text) => text.parse().ok()?,
        _ => return None,
    };
    u16::try_from(number).ok().map(|port| Val::Int(port.into()))
}

pub static SERVE: CommandSpec = CommandSpec {
    name: "serve",
    aliases: &[],
    summary: "Serve the current directory over HTTP",
    description: "Answers GET and HEAD requests with the files under the current \
        directory, and a directory's `index.html`, until interrupted. It listens on the loopback interface unless \
        `--bind` gives another address, and never serves a dotfile or anything \
        that resolves outside the directory.",
    signature: Signature {
        flags: &[Flag {
            id: "bind",
            short: None,
            long: Some("bind"),
            aliases: &[],
            value: FlagValue::Required(Value {
                name: "ADDRESS",
                kind: ValueKind::Text,
            }),
            description: "Listen on ADDRESS instead of 127.0.0.1",
        }],
        positionals: &[Positional {
            name: "PORT",
            kind: ValueKind::Custom {
                expected: "a port from 0 to 65535",
                convert: port,
            },
            description: "The TCP port, 8080 by default; 0 picks a free one",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "serve --bind 0.0.0.0 3000",
        explanation: "Share this directory with the local network on port 3000.",
    }],
    related: &[],
    contract: Contract::NONE,
};

pub async fn serve_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    _tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let address = args.text("bind").unwrap_or("127.0.0.1").to_string();
    let port = match args.operand("PORT") {
        Some(Val::Int(port)) => {
            u16::try_from(*port).map_err(|_| format!("serve: invalid port {port}"))?
        }
        _ => 8080,
    };

    let root = env
        .cwd()
        .canonicalize()
        .map_err(|error| format!("serve: {}: {error}", env.cwd().display()))?;
    env.enforce_capability("serve", CapAction::ReadDir(root.clone()))?;
    env.enforce_capability("serve", CapAction::Network(address.clone()))?;
    let listener = TcpListener::bind((address.as_str(), port))
        .await
        .map_err(|error| {
            fshell_core::diagnostic::Diagnostic::from_io(
                format!("serve: cannot listen on {address}:{port}"),
                &error,
            )
        })?;
    let local = listener
        .local_addr()
        .map_err(|error| fshell_core::diagnostic::Diagnostic::from_io("serve", &error))?;
    eprintln!("serving {} on http://{local}", root.display());

    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (socket, _) = accepted.map_err(|error| fshell_core::diagnostic::Diagnostic::from_io("serve", &error))?;
                let root = root.clone();
                tokio::spawn(async move { respond(socket, &root).await });
            }
            () = env.wait_pipeline_cancelled() => return Ok(()),
        }
    }
}

async fn respond(mut socket: TcpStream, root: &Path) {
    let request = read_request_target(&mut socket).await;
    let (status, content_type, body) = match &request {
        Some((method, target)) if method == "GET" || method == "HEAD" => {
            match resolve(root, target) {
                Some(path) => match tokio::fs::read(&path).await {
                    Ok(content) => ("200 OK", content_type(&path), content),
                    Err(_) => ("404 Not Found", "text/plain", b"Not Found".to_vec()),
                },
                None => ("404 Not Found", "text/plain", b"Not Found".to_vec()),
            }
        }
        Some(_) => (
            "405 Method Not Allowed",
            "text/plain",
            b"Method Not Allowed".to_vec(),
        ),
        None => ("400 Bad Request", "text/plain", b"Bad Request".to_vec()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    // A `HEAD` response carries the headers a `GET` would, without the body.
    if !matches!(&request, Some((method, _)) if method == "HEAD") {
        let _ = socket.write_all(&body).await;
    }
}

/// The method and target of a request, read up to the end of its head.
async fn read_request_target(socket: &mut TcpStream) -> Option<(String, String)> {
    let mut head = Vec::new();
    let mut buffer = [0u8; 2048];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 || head.len() + read > MAX_REQUEST_HEAD {
            return None;
        }
        head.extend_from_slice(&buffer[..read]);
    }
    let line = head.split(|byte| *byte == b'\n').next()?;
    let line = std::str::from_utf8(line).ok()?.trim_end();
    let mut parts = line.split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    Some((method, target))
}

/// The served file a request target names: inside `root`, through no
/// dotfile, and a directory's `index.html`.
fn resolve(root: &Path, target: &str) -> Option<PathBuf> {
    let path = target.split(['?', '#']).next()?;
    let decoded = PathBuf::from(OsString::from_vec(percent_decode(path)?));
    let mut relative = PathBuf::new();
    for component in decoded.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) if !name.as_encoded_bytes().starts_with(b".") => {
                relative.push(name)
            }
            _ => return None,
        }
    }
    let mut path = root.join(relative).canonicalize().ok()?;
    if path.is_dir() {
        path = path.join("index.html").canonicalize().ok()?;
    }
    (path.starts_with(root) && path.is_file()).then_some(path)
}

fn percent_decode(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    (!decoded.contains(&0)).then_some(decoded)
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("html") | Some("htm") => "text/html",
        Some("css") => "text/css",
        Some("js") => "application/javascript",
        Some("json") => "application/json",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_resolve_only_to_visible_files_inside_the_root() {
        let directory = tempfile::tempdir().expect("temporary directory");
        let root = directory.path().canonicalize().expect("root");
        std::fs::write(root.join("page one.html"), "x").expect("page");
        std::fs::write(root.join(".env"), "secret").expect("dotfile");
        std::fs::create_dir(root.join("site")).expect("site");
        std::fs::write(root.join("site/index.html"), "x").expect("index");

        assert_eq!(
            resolve(&root, "/page%20one.html?x=1"),
            Some(root.join("page one.html"))
        );
        assert_eq!(resolve(&root, "/site/"), Some(root.join("site/index.html")));
        assert_eq!(resolve(&root, "/.env"), None);
        assert_eq!(resolve(&root, "/%2eenv"), None);
        assert_eq!(resolve(&root, "/../etc/passwd"), None);
        assert_eq!(resolve(&root, "/site/%00"), None);
    }
}
