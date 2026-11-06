// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The shell's standard input as a stream of lines, for a stage that consumes
//! records but has no producer: `printf 'a\n' | fsh -c count` counts the
//! line it was given, the way `wc -l` would.

use crate::{Env, PipeStream, PipelinePayload};
use fshell_core::Val;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::Arc;

/// How long one blocking wait for input lasts before the reader checks
/// whether anyone still wants its lines.
const POLL_MILLISECONDS: i32 = 50;

/// Stream descriptor 0 line by line, or `None` when it is a terminal (an
/// interactive user is not a data source) or closed.
pub(crate) fn stream(env: &Env, capacity: usize) -> Option<PipeStream> {
    let fd = env.descriptor(0)?.as_raw_fd();
    // SAFETY: isatty only inspects the descriptor.
    if unsafe { libc::isatty(fd) } == 1 {
        return None;
    }
    let fd = Arc::new(crate::descriptors::duplicate_raw(fd, 3).ok()?);
    let (tx, rx) = tokio::sync::mpsc::channel(capacity.max(1));
    let env = env.clone();
    tokio::spawn(async move {
        let mut pending = Vec::new();
        loop {
            let reader = fd.clone();
            let chunk = match tokio::task::spawn_blocking(move || read_ready(&reader)).await {
                Ok(Ok(chunk)) => chunk,
                _ => break,
            };
            let Some(bytes) = chunk else {
                if tx.is_closed() || env.pipeline_cancelled() {
                    return;
                }
                continue;
            };
            if bytes.is_empty() {
                break;
            }
            pending.extend_from_slice(&bytes);
            while let Some(end) = pending.iter().position(|&byte| byte == b'\n') {
                let line: Vec<u8> = pending.drain(..=end).collect();
                let payload = PipelinePayload::Data(Arc::new(line_value(&line)));
                if crate::send_with_backpressure(&env, &tx, payload)
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
        if !pending.is_empty() {
            let payload = PipelinePayload::Data(Arc::new(line_value(&pending)));
            let _ = crate::send_with_backpressure(&env, &tx, payload).await;
        }
    });
    Some(rx)
}

/// One line as a value: text when it is UTF-8, bytes otherwise.
fn line_value(line: &[u8]) -> Val {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    match std::str::from_utf8(line) {
        Ok(text) => Val::String(text.to_string()),
        Err(_) => Val::Blob(line.to_vec()),
    }
}

/// Wait briefly for input. `None` when nothing arrived in time, an empty
/// chunk at end of input.
fn read_ready(fd: &OwnedFd) -> io::Result<Option<Vec<u8>>> {
    let mut pollfd = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pollfd describes one live descriptor for the duration of poll.
    let ready = unsafe { libc::poll(&mut pollfd, 1, POLL_MILLISECONDS) };
    if ready == 0 {
        return Ok(None);
    }
    if ready < 0 {
        return interrupted_or(io::Error::last_os_error());
    }
    let mut buffer = vec![0u8; 64 * 1024];
    // SAFETY: the descriptor is live and the buffer is writable for its length.
    let count = unsafe { libc::read(fd.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
    if count < 0 {
        return interrupted_or(io::Error::last_os_error());
    }
    buffer.truncate(count.unsigned_abs());
    Ok(Some(buffer))
}

fn interrupted_or(error: io::Error) -> io::Result<Option<Vec<u8>>> {
    if error.kind() == io::ErrorKind::Interrupted {
        Ok(None)
    } else {
        Err(error)
    }
}
