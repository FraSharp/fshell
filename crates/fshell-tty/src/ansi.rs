// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Raw ANSI terminal commands owned by fshell.
//!
//! These sequences are the shell's contract with the terminal: changing one
//! changes every snapshot, PTY test, and running session. The exact bytes are
//! pinned by tests so they cannot drift silently.
//!
//! Unix only. This crate targets macOS/Linux; non-Unix builds get stubs.

use std::io::{self, Write};

/// Enter the alternate screen buffer (DECSET 1049).
pub const ENTER_ALTERNATE_SCREEN: &str = "\x1b[?1049h";
/// Leave the alternate screen buffer (DECRST 1049).
pub const LEAVE_ALTERNATE_SCREEN: &str = "\x1b[?1049l";

/// Show the cursor (DECTCEM).
pub const SHOW_CURSOR: &str = "\x1b[?25h";
/// Hide the cursor (DECTCEM).
pub const HIDE_CURSOR: &str = "\x1b[?25l";
/// Enable cursor blinking (DECSET 12).
pub const ENABLE_BLINKING: &str = "\x1b[?12h";
/// Disable cursor blinking (DECRST 12).
pub const DISABLE_BLINKING: &str = "\x1b[?12l";

/// Clear the whole screen (ED 2).
pub const CLEAR_ALL: &str = "\x1b[2J";
/// Clear from the cursor down (ED 0).
pub const CLEAR_FROM_CURSOR_DOWN: &str = "\x1b[J";
/// Clear from the cursor up (ED 1).
pub const CLEAR_FROM_CURSOR_UP: &str = "\x1b[1J";
/// Clear the current line (EL 2).
pub const CLEAR_CURRENT_LINE: &str = "\x1b[2K";
/// Clear from the cursor to the end of the line (EL 0).
pub const CLEAR_UNTIL_NEW_LINE: &str = "\x1b[K";

/// Enable mouse capture: button and drag tracking modes (1000, 1002, 1015, 1006).
pub const ENABLE_MOUSE_CAPTURE: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1015h\x1b[?1006h";
/// Disable mouse capture, in reverse order.
pub const DISABLE_MOUSE_CAPTURE: &str = "\x1b[?1006l\x1b[?1015l\x1b[?1002l\x1b[?1000l";

/// Enable focus-change reporting (DECSET 1004).
pub const ENABLE_FOCUS_CHANGE: &str = "\x1b[?1004h";
/// Disable focus-change reporting (DECRST 1004).
pub const DISABLE_FOCUS_CHANGE: &str = "\x1b[?1004l";

/// Enable bracketed paste (DECSET 2004).
pub const ENABLE_BRACKETED_PASTE: &str = "\x1b[?2004h";
/// Disable bracketed paste (DECRST 2004).
pub const DISABLE_BRACKETED_PASTE: &str = "\x1b[?2004l";

/// Save the cursor position (SCO).
pub const SAVE_POSITION: &str = "\x1b7";
/// Restore the cursor position (SCO).
pub const RESTORE_POSITION: &str = "\x1b8";

/// Kitty keyboard enhancement reset written by the emergency restore path.
pub const RESET_KEYBOARD_ENHANCEMENTS: &str = "\x1b[=0u";

/// Mark the start of an interactive prompt (OSC 133;A, semantic prompts).
///
/// `click_events=1` asks the terminal to report a click on the prompt to the
/// shell as an SGR left-button press with absolute coordinates, without the
/// shell enabling mouse reporting. `redraw=0` stops the terminal from erasing
/// the prompt on resize: the editor reanchors and repaints it itself. Some
/// terminals start a fresh line when the cursor is not in column zero, so
/// this is written before the prompt's origin is saved.
pub const PROMPT_START: &str = "\x1b]133;A;click_events=1;redraw=0\x1b\\";
/// Mark the end of the command line and the start of its output (OSC 133;C).
/// The terminal stops treating clicks as prompt clicks from here on.
pub const COMMAND_OUTPUT_START: &str = "\x1b]133;C\x1b\\";

/// Mark the end of a command's output with its exit status (OSC 133;D).
pub fn command_finished(out: &mut impl Write, status: i64) -> io::Result<()> {
    write!(out, "\x1b]133;D;{status}\x1b\\")
}

/// Ask the terminal to put `text` on the system clipboard (OSC 52).
pub fn copy_to_clipboard(out: &mut impl Write, text: &str) -> io::Result<()> {
    write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()))
}

/// Padded base64 in the standard alphabet (RFC 4648 §4).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk
            .iter()
            .zip([16, 8, 0])
            .fold(0u32, |group, (&byte, shift)| {
                group | u32::from(byte) << shift
            });
        for index in 0..4 {
            if index <= chunk.len() {
                let sextet = (group >> (18 - 6 * index)) & 0x3f;
                text.push(char::from(ALPHABET[sextet as usize]));
            } else {
                text.push('=');
            }
        }
    }
    text
}

/// A piece of terminal output: text, or one escape sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Segment<'a> {
    Text(&'a str),
    Escape(&'a str),
}

/// Split terminal output into its text and its escape sequences: control
/// sequences (CSI), the string commands (OSC, DCS, SOS, PM, APC) up to their
/// BEL or ST terminator, and the two-character escapes. A sequence cut short
/// by the end of the output runs to its end.
pub fn segments(output: &str) -> Segments<'_> {
    Segments { rest: output }
}

/// The text of terminal output without its escape sequences.
pub fn strip(output: &str) -> String {
    segments(output)
        .filter_map(|segment| match segment {
            Segment::Text(text) => Some(text),
            Segment::Escape(_) => None,
        })
        .collect()
}

/// The iterator [`segments`] returns.
pub struct Segments<'a> {
    rest: &'a str,
}

impl<'a> Iterator for Segments<'a> {
    type Item = Segment<'a>;

    fn next(&mut self) -> Option<Segment<'a>> {
        if self.rest.is_empty() {
            return None;
        }
        // Every length below ends on an ASCII byte or before a non-ASCII
        // lead byte, so it is a character boundary.
        let (segment, rest) = match self.rest.find('\x1b') {
            Some(0) => {
                let (escape, rest) = self.rest.split_at(escape_length(self.rest.as_bytes()));
                (Segment::Escape(escape), rest)
            }
            Some(start) => {
                let (text, rest) = self.rest.split_at(start);
                (Segment::Text(text), rest)
            }
            None => (Segment::Text(self.rest), ""),
        };
        self.rest = rest;
        Some(segment)
    }
}

/// The length of the escape sequence `bytes` starts with, ESC included.
fn escape_length(bytes: &[u8]) -> usize {
    match bytes.get(1) {
        Some(b'[') => sequence_end(bytes, 0x20..=0x3f, 0x40..=0x7e),
        Some(b']' | b'P' | b'X' | b'^' | b'_') => string_end(bytes),
        Some(0x20..=0x2f) => sequence_end(bytes, 0x20..=0x2f, 0x30..=0x7e),
        Some(0x30..=0x7e) => 2,
        _ => 1,
    }
}

/// The end of a sequence of `body` bytes closed by one `last` byte. A byte in
/// neither range is not part of the sequence, which ends before it.
fn sequence_end(
    bytes: &[u8],
    body: std::ops::RangeInclusive<u8>,
    last: std::ops::RangeInclusive<u8>,
) -> usize {
    let mut end = 2;
    while let Some(byte) = bytes.get(end) {
        if last.contains(byte) {
            return end + 1;
        }
        if !body.contains(byte) {
            break;
        }
        end += 1;
    }
    end
}

/// The end of a string command: after BEL or ST (`ESC \`), or before an ESC
/// that starts another sequence.
fn string_end(bytes: &[u8]) -> usize {
    let mut end = 2;
    while let Some(&byte) = bytes.get(end) {
        match byte {
            0x07 => return end + 1,
            0x1b if bytes.get(end + 1) == Some(&b'\\') => return end + 2,
            0x1b => break,
            _ => end += 1,
        }
    }
    end
}

fn write_all(out: &mut impl Write, bytes: &str) -> io::Result<()> {
    out.write_all(bytes.as_bytes())
}

/// Move the cursor to a zero-based `(column, row)` (CUP).
pub fn move_to(out: &mut impl Write, column: u16, row: u16) -> io::Result<()> {
    write!(
        out,
        "\x1b[{};{}H",
        row.saturating_add(1),
        column.saturating_add(1)
    )
}

/// Move the cursor to a zero-based column (CHA).
pub fn move_to_column(out: &mut impl Write, column: u16) -> io::Result<()> {
    write!(out, "\x1b[{}G", column.saturating_add(1))
}

/// Write raw bytes, without interpretation.
pub fn print(out: &mut impl Write, text: &str) -> io::Result<()> {
    out.write_all(text.as_bytes())
}

/// Enter alternate screen and flush.
pub fn enter_alternate_screen(out: &mut impl Write) -> io::Result<()> {
    write_all(out, ENTER_ALTERNATE_SCREEN)?;
    out.flush()
}

/// Leave alternate screen and flush.
pub fn leave_alternate_screen(out: &mut impl Write) -> io::Result<()> {
    write_all(out, LEAVE_ALTERNATE_SCREEN)?;
    out.flush()
}

/// Show cursor and flush.
pub fn show_cursor(out: &mut impl Write) -> io::Result<()> {
    write_all(out, SHOW_CURSOR)?;
    out.flush()
}

/// Hide cursor and flush.
pub fn hide_cursor(out: &mut impl Write) -> io::Result<()> {
    write_all(out, HIDE_CURSOR)?;
    out.flush()
}

/// Enable cursor blinking and flush.
pub fn enable_blinking(out: &mut impl Write) -> io::Result<()> {
    write_all(out, ENABLE_BLINKING)?;
    out.flush()
}

/// Disable cursor blinking and flush.
pub fn disable_blinking(out: &mut impl Write) -> io::Result<()> {
    write_all(out, DISABLE_BLINKING)?;
    out.flush()
}

/// Clear current line and flush.
pub fn clear_current_line(out: &mut impl Write) -> io::Result<()> {
    write_all(out, CLEAR_CURRENT_LINE)?;
    out.flush()
}

/// Clear from cursor down and flush.
pub fn clear_from_cursor_down(out: &mut impl Write) -> io::Result<()> {
    write_all(out, CLEAR_FROM_CURSOR_DOWN)?;
    out.flush()
}

/// Clear entire screen and flush.
pub fn clear_all(out: &mut impl Write) -> io::Result<()> {
    write_all(out, CLEAR_ALL)?;
    out.flush()
}

/// Enable mouse capture and flush.
pub fn enable_mouse_capture(out: &mut impl Write) -> io::Result<()> {
    write_all(out, ENABLE_MOUSE_CAPTURE)?;
    out.flush()
}

/// Disable mouse capture and flush.
pub fn disable_mouse_capture(out: &mut impl Write) -> io::Result<()> {
    write_all(out, DISABLE_MOUSE_CAPTURE)?;
    out.flush()
}

/// Enable bracketed paste and flush.
pub fn enable_bracketed_paste(out: &mut impl Write) -> io::Result<()> {
    write_all(out, ENABLE_BRACKETED_PASTE)?;
    out.flush()
}

/// Disable bracketed paste and flush.
pub fn disable_bracketed_paste(out: &mut impl Write) -> io::Result<()> {
    write_all(out, DISABLE_BRACKETED_PASTE)?;
    out.flush()
}

/// Save cursor position and flush.
pub fn save_position(out: &mut impl Write) -> io::Result<()> {
    write_all(out, SAVE_POSITION)?;
    out.flush()
}

/// Restore cursor position and flush.
pub fn restore_position(out: &mut impl Write) -> io::Result<()> {
    write_all(out, RESTORE_POSITION)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buf(f: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> Vec<u8> {
        let mut out = Vec::new();
        f(&mut out).expect("write to Vec never fails");
        out
    }

    #[test]
    fn escape_bytes_are_pinned() {
        assert_eq!(ENTER_ALTERNATE_SCREEN.as_bytes(), b"\x1b[?1049h");
        assert_eq!(LEAVE_ALTERNATE_SCREEN.as_bytes(), b"\x1b[?1049l");
        assert_eq!(SHOW_CURSOR.as_bytes(), b"\x1b[?25h");
        assert_eq!(HIDE_CURSOR.as_bytes(), b"\x1b[?25l");
        assert_eq!(ENABLE_BLINKING.as_bytes(), b"\x1b[?12h");
        assert_eq!(DISABLE_BLINKING.as_bytes(), b"\x1b[?12l");
        assert_eq!(CLEAR_ALL.as_bytes(), b"\x1b[2J");
        assert_eq!(CLEAR_FROM_CURSOR_DOWN.as_bytes(), b"\x1b[J");
        assert_eq!(CLEAR_FROM_CURSOR_UP.as_bytes(), b"\x1b[1J");
        assert_eq!(CLEAR_CURRENT_LINE.as_bytes(), b"\x1b[2K");
        assert_eq!(CLEAR_UNTIL_NEW_LINE.as_bytes(), b"\x1b[K");
        assert_eq!(
            ENABLE_MOUSE_CAPTURE.as_bytes(),
            b"\x1b[?1000h\x1b[?1002h\x1b[?1015h\x1b[?1006h"
        );
        assert_eq!(
            DISABLE_MOUSE_CAPTURE.as_bytes(),
            b"\x1b[?1006l\x1b[?1015l\x1b[?1002l\x1b[?1000l"
        );
        assert_eq!(ENABLE_FOCUS_CHANGE.as_bytes(), b"\x1b[?1004h");
        assert_eq!(DISABLE_FOCUS_CHANGE.as_bytes(), b"\x1b[?1004l");
        assert_eq!(ENABLE_BRACKETED_PASTE.as_bytes(), b"\x1b[?2004h");
        assert_eq!(DISABLE_BRACKETED_PASTE.as_bytes(), b"\x1b[?2004l");
        assert_eq!(SAVE_POSITION.as_bytes(), b"\x1b7");
        assert_eq!(RESTORE_POSITION.as_bytes(), b"\x1b8");
        assert_eq!(
            PROMPT_START.as_bytes(),
            b"\x1b]133;A;click_events=1;redraw=0\x1b\\"
        );
        assert_eq!(COMMAND_OUTPUT_START.as_bytes(), b"\x1b]133;C\x1b\\");
    }

    #[test]
    fn command_finished_reports_the_exit_status() {
        assert_eq!(buf(|o| command_finished(o, 0)), b"\x1b]133;D;0\x1b\\");
        assert_eq!(buf(|o| command_finished(o, 130)), b"\x1b]133;D;130\x1b\\");
    }

    #[test]
    fn cursor_addressing_is_one_based() {
        assert_eq!(buf(|o| move_to(o, 0, 0)), b"\x1b[1;1H");
        assert_eq!(buf(|o| move_to(o, 10, 5)), b"\x1b[6;11H");
        assert_eq!(buf(|o| move_to_column(o, 0)), b"\x1b[1G");
    }
}
