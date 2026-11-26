// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Session-owned raw mode, lent to whoever needs the terminal cooked.
//!
//! An interactive application holds raw input plus its auxiliary modes for
//! its whole lifetime; a child that inherits the terminal needs a cooked one
//! instead, and so does an in-process command that reads a line. The terminal
//! is cooked exactly while something holds it ([`lend_to_child`],
//! [`cook_for_reading`]), so a command that runs in process never changes it.
//! Keeping the transitions here means every caller restores exactly what it
//! changed, in one order.
//!
//! The holder count is held across each termios change: it is what keeps the
//! count and the terminal's actual state from drifting apart when two holders
//! start or finish at once. No lock is held past the transition.

use std::io::Write;

use parking_lot::Mutex;

use crate::ansi;
use crate::lifecycle::emergency_restore_terminal;
use crate::raw::{disable_raw_mode, enable_raw_mode};

/// Auxiliary modes an interactive session keeps enabled alongside raw input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawSessionModes {
    pub bracketed_paste: bool,
    pub focus_change: bool,
    pub mouse: bool,
    pub disable_blinking: bool,
}

impl Default for RawSessionModes {
    fn default() -> Self {
        Self {
            bracketed_paste: true,
            focus_change: true,
            mouse: true,
            disable_blinking: true,
        }
    }
}

/// The state a session re-enters when it takes the terminal back: `None`
/// while no interactive session holds the terminal.
static SESSION_MODES: Mutex<Option<RawSessionModes>> = Mutex::new(None);

/// How many holders need the terminal cooked: a child process that owns it, or
/// an in-process reader using its line discipline. The terminal is cooked
/// while the count is nonzero.
static COOKED_HOLDERS: Mutex<usize> = Mutex::new(0);

/// Owner of raw mode for the life of an interactive session.
///
/// Dropping it restores the terminal even if the task panics. Nothing else
/// should toggle raw mode while a session is alive.
pub struct RawSession {
    modes: RawSessionModes,
}

impl RawSession {
    /// Enter raw mode plus the requested auxiliary modes.
    ///
    /// Returns an error instead of panicking so callers can exit gracefully
    /// when the terminal cannot enter raw mode (for example, not a tty).
    pub fn enter(modes: RawSessionModes) -> std::io::Result<Self> {
        enter_raw_mode(modes)?;
        set_session_modes(Some(modes));
        Ok(Self { modes })
    }

    /// Re-enter the session's raw state after a child gave the terminal back
    /// or a SIGTSTP resume, where the kernel may have reset termios behind us.
    /// Idempotent.
    pub fn reenter(&self) {
        let _ = enter_raw_mode(self.modes);
    }
}

impl Drop for RawSession {
    fn drop(&mut self) {
        set_session_modes(None);
        emergency_restore_terminal();
    }
}

/// The terminal given to a holder that needs it cooked: cooked while this
/// guard lives, and raw again when the last holder gives it back.
#[must_use = "the terminal is cooked only while the guard lives"]
pub struct TerminalLoan {
    held: bool,
}

/// Hand the terminal's line discipline to a child process that will own it.
///
/// Returns `None` when the shell does not hold the terminal raw, so there is
/// nothing to hand over: a script, a captured command, or a child spawned
/// while another holder already has it. A loan held around a child's whole
/// life is what keeps the terminal cooked exactly while a child holds it; an
/// in-process command changes nothing unless it reads a line or keys itself
/// ([`cook_for_reading`], [`raw_for_reading`]).
pub fn lend_to_child() -> std::io::Result<Option<TerminalLoan>> {
    Ok(take_cooked()?.then_some(TerminalLoan { held: true }))
}

/// Count one more cooked holder, cooking the terminal for the first. False
/// when no session holds the terminal raw, so there is nothing to hold.
fn take_cooked() -> std::io::Result<bool> {
    // The holder count is always taken before the session modes.
    let mut holders = COOKED_HOLDERS.lock();
    if SESSION_MODES.lock().is_none() {
        return Ok(false);
    }
    if *holders == 0 {
        enter_cooked_mode()?;
    }
    *holders += 1;
    Ok(true)
}

impl Drop for TerminalLoan {
    fn drop(&mut self) {
        if self.held {
            self.held = false;
            release_cooked();
        }
    }
}

/// Cooked line discipline for an in-process reader, restored on drop.
#[must_use = "the terminal is cooked only while the guard lives"]
pub struct CookedReading {
    held: bool,
}

/// Cook the terminal for an in-process command that reads a line, as `read`
/// and a confirmation prompt do.
///
/// A no-op when no interactive session holds the terminal raw. While a child's
/// loan has it cooked, the reader counts as a holder too, so the terminal stays
/// cooked until both are done.
pub fn cook_for_reading() -> std::io::Result<CookedReading> {
    Ok(CookedReading {
        held: take_cooked()?,
    })
}

impl Drop for CookedReading {
    fn drop(&mut self) {
        if self.held {
            self.held = false;
            release_cooked();
        }
    }
}

/// Raw input for an in-process reader that decodes keys itself, restored on
/// drop.
#[must_use = "raw input is held only while the guard lives"]
pub struct RawReading {
    restore: bool,
}

/// Take raw input for an in-process key reader such as `read -s`.
///
/// A no-op when a session already holds the terminal raw; a reader that runs
/// while a child's loan has the terminal cooked takes it back for itself and
/// gives the cooked terminal back afterwards.
pub fn raw_for_reading() -> std::io::Result<RawReading> {
    let holders = COOKED_HOLDERS.lock();
    if *holders == 0 && SESSION_MODES.lock().is_some() {
        return Ok(RawReading { restore: false });
    }
    enable_raw_mode()?;
    Ok(RawReading { restore: true })
}

impl Drop for RawReading {
    fn drop(&mut self) {
        if !self.restore {
            return;
        }
        self.restore = false;
        // Held while the termios changes, so a loan taken or released
        // meanwhile cannot leave the session's state and the terminal's
        // disagreeing.
        let holders = COOKED_HOLDERS.lock();
        let _ = disable_raw_mode();
        if *holders == 0
            && let Some(modes) = *SESSION_MODES.lock()
        {
            let _ = enter_raw_mode(modes);
        }
    }
}

/// Give one cooked holder back, re-entering the session's raw state when it
/// was the last one.
fn release_cooked() {
    // The holder count is always taken before the session modes.
    let mut holders = COOKED_HOLDERS.lock();
    *holders = holders.saturating_sub(1);
    if *holders != 0 {
        return;
    }
    if let Some(modes) = *SESSION_MODES.lock() {
        // Failing to restore raw leaves the terminal cooked rather than
        // broken; the next command that needs it reports the error.
        let _ = enter_raw_mode(modes);
    }
}

fn set_session_modes(modes: Option<RawSessionModes>) {
    *SESSION_MODES.lock() = modes;
}

/// Enter the cooked input state for command execution without changing the
/// session's steady cursor policy. Full-screen children may set their own
/// cursor mode; the session restores its state when they return.
pub fn enter_cooked_mode() -> std::io::Result<()> {
    let mut out = std::io::stdout();
    out.flush()?;
    out.write_all(ansi::RESET_KEYBOARD_ENHANCEMENTS.as_bytes())?;
    out.write_all(ansi::DISABLE_BRACKETED_PASTE.as_bytes())?;
    out.write_all(ansi::DISABLE_FOCUS_CHANGE.as_bytes())?;
    out.write_all(ansi::DISABLE_MOUSE_CAPTURE.as_bytes())?;
    out.write_all(ansi::SHOW_CURSOR.as_bytes())?;
    out.flush()?;
    disable_raw_mode()
}

/// Enter raw mode plus `modes`, restoring the terminal if any write fails.
fn enter_raw_mode(modes: RawSessionModes) -> std::io::Result<()> {
    enable_raw_mode()?;
    let mut out = std::io::stdout();
    let result = (|| {
        // Drop any keyboard-enhancement state a previous program left on.
        out.write_all(ansi::RESET_KEYBOARD_ENHANCEMENTS.as_bytes())?;
        if modes.disable_blinking {
            out.write_all(ansi::DISABLE_BLINKING.as_bytes())?;
        }
        if modes.bracketed_paste {
            out.write_all(ansi::ENABLE_BRACKETED_PASTE.as_bytes())?;
        }
        if modes.focus_change {
            out.write_all(ansi::ENABLE_FOCUS_CHANGE.as_bytes())?;
        }
        if modes.mouse {
            out.write_all(ansi::ENABLE_MOUSE_CAPTURE.as_bytes())?;
        } else {
            out.write_all(ansi::DISABLE_MOUSE_CAPTURE.as_bytes())?;
        }
        // Hide the child's cursor immediately when returning ownership to the
        // interactive editor. The next completed render moves it before
        // showing it again; otherwise it flashes at the child's exit point.
        ansi::hide_cursor(&mut out)?;
        out.flush()
    })();
    if result.is_err() {
        emergency_restore_terminal();
    }
    result
}
