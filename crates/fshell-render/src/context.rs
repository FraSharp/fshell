// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What a diagnostic's destination decides: its format, colour, width and
//! glyphs.
//!
//! `Auto` and `ColorChoice::Auto` are resolved once, when the sink is built,
//! so a renderer never has to ask where its text is going.

use serde::{Deserialize, Serialize};
use std::io::IsTerminal;

/// The width used when nothing better is known, and the width of a record's
/// `rendered` field.
const DEFAULT_WIDTH: usize = 100;

/// Box drawing below this width leaves no room for a source line.
const MIN_WIDTH: usize = 20;

/// The widest context. A source line wider than this is still trimmed around
/// its label.
const MAX_WIDTH: usize = 200;

/// How a diagnostic is written.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderFormat {
    /// `Human` on a terminal, `Compact` everywhere else.
    #[default]
    Auto,
    /// Framed, with a source excerpt.
    Human,
    /// One line naming the location, severity and code.
    Compact,
    /// The code's metadata and this occurrence.
    Explain,
    /// One JSON object on one line.
    Json,
    /// POSIX shell text: no code, no frame.
    Posix,
}

impl RenderFormat {
    pub const fn name(self) -> &'static str {
        match self {
            RenderFormat::Auto => "auto",
            RenderFormat::Human => "human",
            RenderFormat::Compact => "compact",
            RenderFormat::Explain => "explain",
            RenderFormat::Json => "json",
            RenderFormat::Posix => "posix",
        }
    }

    /// Every spelling a setting or a flag accepts.
    pub const NAMES: &'static [&'static str] = &[
        "auto",
        "human",
        "graphical",
        "compact",
        "explain",
        "json",
        "posix",
    ];

    /// Resolve a configured spelling.
    ///
    /// `graphical` is the name this format had before it became `human`, and
    /// saved settings may still carry it.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "auto" => Some(RenderFormat::Auto),
            "human" | "graphical" => Some(RenderFormat::Human),
            "compact" => Some(RenderFormat::Compact),
            "explain" => Some(RenderFormat::Explain),
            "json" => Some(RenderFormat::Json),
            "posix" => Some(RenderFormat::Posix),
            _ => None,
        }
    }
}

impl std::fmt::Display for RenderFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// The configured colour preference.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorChoice {
    /// Colour a terminal, and only a terminal, unless the environment says no.
    #[default]
    Auto,
    /// Colour even a pipe (`error_color = always`).
    Always,
    /// Never colour (`--no-color`, `error_color = off`).
    Never,
}

impl ColorChoice {
    pub const fn name(self) -> &'static str {
        match self {
            ColorChoice::Auto => "auto",
            ColorChoice::Always => "always",
            ColorChoice::Never => "never",
        }
    }

    /// Resolve a setting, accepting the booleans earlier releases wrote.
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "auto" | "true" | "on" => Some(ColorChoice::Auto),
            "always" => Some(ColorChoice::Always),
            "never" | "false" | "off" => Some(ColorChoice::Never),
            _ => None,
        }
    }
}

impl std::fmt::Display for ColorChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Where a rendered diagnostic is written.
///
/// It decides what `Auto` means and how wide a line may be; it never decides
/// whether the failure is reported, which classification already did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    /// The shell's standard error.
    Stderr,
    /// The shell's standard output, where `2>&1` can send a report.
    Stdout,
    /// A file a statement redirected its standard error to.
    File,
    /// A buffer the caller reads back: `2>&1`, a capture, a test.
    Buffer,
    /// Nowhere, as in `2>/dev/null`.
    Null,
}

impl Destination {
    pub fn is_terminal(self) -> bool {
        match self {
            Destination::Stderr => std::io::stderr().is_terminal(),
            Destination::Stdout => std::io::stdout().is_terminal(),
            Destination::File | Destination::Buffer | Destination::Null => false,
        }
    }
}

/// Whether colour is right for a surface that is a terminal only sometimes.
///
/// One resolver for diagnostics, help and pipeline highlighting: `Always`
/// overrides the environment, `Auto` follows it.
pub fn color_enabled(choice: ColorChoice, is_terminal: bool) -> bool {
    let environment_allows =
        || std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty()) && term_allows();
    match choice {
        // `always` means a pipe as well, but the environment can still forbid
        // colour: `NO_COLOR` is a person's decision, not a terminal's.
        ColorChoice::Always => environment_allows(),
        ColorChoice::Never => false,
        ColorChoice::Auto => is_terminal && environment_allows(),
    }
}

/// How the shell was configured to write diagnostics.
///
/// The sink resolves it against a destination; the settings themselves say
/// nothing about where the text is going.
#[derive(Clone, Copy, Debug, Default)]
pub struct RenderSettings {
    pub format: RenderFormat,
    pub color: ColorChoice,
    /// Draw with ASCII instead of Unicode box characters.
    pub ascii: bool,
}

/// The resolved context one destination renders in.
#[derive(Clone, Copy, Debug)]
pub struct RenderContext {
    format: RenderFormat,
    color: bool,
    width: usize,
    unicode: bool,
}

impl RenderContext {
    /// Resolve the configured format, colour and glyphs for `destination`.
    pub fn resolve(settings: RenderSettings, destination: Destination) -> Self {
        let terminal = destination.is_terminal();
        let format = match settings.format {
            RenderFormat::Auto if terminal => RenderFormat::Human,
            RenderFormat::Auto => RenderFormat::Compact,
            explicit => explicit,
        };
        Self {
            format,
            color: color_enabled(settings.color, terminal),
            width: resolved_width(destination),
            unicode: !settings.ascii && unicode_available(),
        }
    }

    /// The record's `rendered` context: human, colourless, 100 columns, unicode.
    ///
    /// It must not depend on the destination or the environment, or two shells
    /// would disagree about the same record.
    pub const fn deterministic() -> Self {
        Self {
            format: RenderFormat::Human,
            color: false,
            width: DEFAULT_WIDTH,
            unicode: true,
        }
    }

    /// A context built for a test or a caller that resolved its own surface.
    ///
    /// `Auto` becomes `Compact`; resolve it against a [`Destination`] when the
    /// surface is a terminal.
    pub const fn new(format: RenderFormat, color: bool, width: usize, unicode: bool) -> Self {
        Self {
            format: match format {
                RenderFormat::Auto => RenderFormat::Compact,
                explicit => explicit,
            },
            color,
            width,
            unicode,
        }
    }

    /// The format actually rendered; never `Auto`.
    pub const fn format(self) -> RenderFormat {
        self.format
    }

    pub const fn color(self) -> bool {
        self.color
    }

    pub const fn width(self) -> usize {
        self.width
    }

    pub const fn unicode(self) -> bool {
        self.unicode
    }
}

fn resolved_width(destination: Destination) -> usize {
    if let Some(columns) = std::env::var("COLUMNS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        && columns > 0
    {
        return columns.clamp(MIN_WIDTH, MAX_WIDTH);
    }
    if matches!(destination, Destination::Stderr | Destination::Stdout)
        && let Some(columns) = terminal_columns(destination)
    {
        return columns.clamp(MIN_WIDTH, MAX_WIDTH);
    }
    DEFAULT_WIDTH
}

/// Whether `TERM` permits colour and box-drawing glyphs. An unset `TERM` is
/// not the same as a dumb one.
fn term_allows() -> bool {
    match std::env::var("TERM") {
        Ok(term) => term != "dumb",
        Err(_) => true,
    }
}

fn unicode_available() -> bool {
    term_allows()
}

#[cfg(unix)]
fn terminal_columns(destination: Destination) -> Option<usize> {
    let fd = if destination == Destination::Stdout {
        1
    } else {
        2
    };
    fshell_tty::terminal_size(fd).map(|(columns, _)| usize::from(columns))
}

#[cfg(not(unix))]
fn terminal_columns(_destination: Destination) -> Option<usize> {
    None
}
