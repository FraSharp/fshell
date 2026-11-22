// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The shell's standard input as a byte stream, for a stage with no producer
//! before it: `printf 'a\n' | fsh -c count` counts the line it was given, the
//! way `wc -l` would. The stage's edge decodes the bytes if it reads records.

use crate::{Env, PipeStream, PipelinePayload};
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
    let (tx, rx) = crate::pipe_channel(capacity.max(1));
    let env = env.clone();
    tokio::spawn(async move {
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
            if crate::send_with_backpressure(&env, &tx, PipelinePayload::Bytes(bytes.into()))
                .await
                .is_err()
            {
                return;
            }
        }
    });
    Some(rx)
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
