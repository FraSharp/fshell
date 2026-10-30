// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use base64::Engine as _;

/// Copy text to the system clipboard, falling back to OSC 52 so a terminal
/// can take it when no native clipboard is reachable (e.g. over SSH).
pub fn copy_to_clipboard(text: &str) -> bool {
    native::copy(text) || osc_52_copy(text)
}

/// Read text from the system clipboard.
pub fn paste_from_clipboard() -> Option<String> {
    native::paste()
}

#[cfg(target_os = "macos")]
mod native {
    use std::io::Write;
    use std::process::{Command, Stdio};

    // The pasteboard tools decode and encode text in the locale's charset.
    const UTF8_LOCALE: (&str, &str) = ("LC_CTYPE", "UTF-8");

    pub fn copy(text: &str) -> bool {
        let Ok(mut child) = Command::new("/usr/bin/pbcopy")
            .env(UTF8_LOCALE.0, UTF8_LOCALE.1)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        let written = child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(text.as_bytes()).is_ok());
        child.wait().is_ok_and(|status| status.success()) && written
    }

    pub fn paste() -> Option<String> {
        let output = Command::new("/usr/bin/pbpaste")
            .env(UTF8_LOCALE.0, UTF8_LOCALE.1)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

#[cfg(not(target_os = "macos"))]
mod native {
    use arboard::Clipboard;

    pub fn copy(text: &str) -> bool {
        Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(text.to_owned()))
            .is_ok()
    }

    pub fn paste() -> Option<String> {
        Clipboard::new().ok()?.get_text().ok()
    }
}

/// OSC 52 copy escape — encodes the text as base64 and writes the escape
/// sequence to stdout for terminal integration. Callers (Alt+C/X) run in
/// the event loop between draws, so the write cannot be interleaved inside
/// a ratatui frame.
fn osc_52_copy(text: &str) -> bool {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let seq = format!("\x1b]52;c;{encoded}\x07");
    use std::io::Write;
    let mut stdout = std::io::stdout();
    let _ = write!(stdout, "{seq}");
    let _ = stdout.flush();
    true
}
