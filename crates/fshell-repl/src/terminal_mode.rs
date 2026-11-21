// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Scoped terminal mode for fullscreen sub-interfaces.
//!
//! Fullscreen helpers can be entered from either a cooked shell or the FTUI
//! session. They must restore the state they found instead of assuming that
//! they own raw mode for the entire process.

use std::io;

use fshell_terminal::session::{TerminalDevice, TerminalMode, TerminalSession};

pub struct FullscreenTerminalGuard {
    _session: TerminalSession,
}

impl FullscreenTerminalGuard {
    pub fn enter(hide_cursor: bool) -> io::Result<Self> {
        Self::enter_with(hide_cursor, false)
    }

    /// Enter fullscreen with the wheel and clicks reported as input events.
    /// The terminal stops handling text selection itself while this is active.
    pub fn enter_capturing_mouse() -> io::Result<Self> {
        Self::enter_with(true, true)
    }

    fn enter_with(hide_cursor: bool, enable_mouse: bool) -> io::Result<Self> {
        if !fshell_engine::term_supports_ui() {
            return Err(io::Error::other("the terminal cannot be driven"));
        }
        let device = TerminalDevice::auto()?;
        let options = fshell_terminal::session::TerminalSessionOptions {
            mode: TerminalMode::Fullscreen,
            hide_cursor,
            enable_mouse,
            ..Default::default()
        };
        let session = TerminalSession::enter(device, options).map_err(io::Error::other)?;
        Ok(Self { _session: session })
    }
}
