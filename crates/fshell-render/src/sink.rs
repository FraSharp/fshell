// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! One sink per destination.

use crate::context::{Destination, RenderContext, RenderFormat, RenderSettings};
use fshell_core::diagnostic::{Diagnostic, PolicyLookup, PosixPresentation, RetiredCode, Severity};

/// The renderer for one destination.
///
/// It resolves the configured format, colour, width and glyphs once, applies
/// the diagnostic policy, and produces the text that destination writes. A
/// suppressed diagnostic, or one bound for `2>/dev/null`, renders to nothing.
pub struct Sink {
    context: RenderContext,
    destination: Destination,
}

impl Sink {
    pub fn new(destination: Destination, settings: RenderSettings) -> Self {
        Self {
            context: RenderContext::resolve(settings, destination),
            destination,
        }
    }

    /// A sink whose surface the caller resolved itself.
    pub const fn with_context(destination: Destination, context: RenderContext) -> Self {
        Self {
            context,
            destination,
        }
    }

    /// The resolved context: never `Auto`, and colour already decided.
    pub const fn context(&self) -> RenderContext {
        self.context
    }

    pub const fn format(&self) -> RenderFormat {
        self.context.format()
    }

    /// A retired code's notice: its identity, why it left and what replaced it.
    ///
    /// No policy applies and no format changes it: the notice describes a
    /// code, it is not a diagnostic.
    pub fn render_retired(&self, retired: &RetiredCode) -> Option<String> {
        if self.destination == Destination::Null {
            return None;
        }
        Some(
            crate::explain::render_retired(retired, self.context)
                .trim_end_matches('\n')
                .to_string(),
        )
    }

    /// The diagnostic as this destination writes it, without a trailing
    /// newline, followed by the shell's own trailing line when it carries one.
    /// The `json` record carries that line inside its `rendered` text instead,
    /// so a record stays one object on one line.
    /// `None` when the destination or the policy writes nothing.
    pub fn render(&self, diag: &Diagnostic, policy: &dyn PolicyLookup) -> Option<String> {
        if self.destination == Destination::Null {
            return None;
        }
        let effective = diag.classify(policy);
        if effective.suppressed {
            return None;
        }
        let text = match self.context.format() {
            RenderFormat::Human => {
                crate::human::render(diag, effective.severity, self.context, policy)
            }
            RenderFormat::Compact => {
                crate::compact::render(diag, effective.severity, self.context, policy)
            }
            RenderFormat::Explain => crate::explain::render(diag, self.context, policy),
            // `json`'s record already ends its `rendered` text with the
            // trailing line: composing it again would append a bare second
            // line after the object and break NDJSON.
            RenderFormat::Json => return Some(crate::json::render(diag, policy)),
            RenderFormat::Posix => posix(diag, effective.severity, self.context, policy),
            // A context resolved from `Auto` never keeps it; a context built
            // for a caller's own surface is written compactly.
            RenderFormat::Auto => {
                crate::compact::render(diag, effective.severity, self.context, policy)
            }
        };
        Some(with_trailing_line(diag, &text))
    }
}

/// POSIX shell text: no code, no frame.
///
/// A suggestion the shell has for the word follows the line it corrects, in
/// the words every format writes it: POSIX has no such notion, but a person
/// typing at the shell still gets the correction. A code POSIX has no notion
/// of keeps the rich report, which already carries its suggestions.
fn posix(
    diag: &Diagnostic,
    severity: Severity,
    context: RenderContext,
    policy: &dyn PolicyLookup,
) -> String {
    let presentation = diag.code().posix_presentation();
    let mut text = match presentation {
        PosixPresentation::Exact => diag.message().to_string(),
        PosixPresentation::Plain => format!("fsh: {}", diag.message()),
        PosixPresentation::Located => located(diag),
        PosixPresentation::Native => return crate::human::render(diag, severity, context, policy),
    };
    if !diag.suggestions().is_empty() {
        text.push_str(&format!(
            "\nhelp: did you mean {}?",
            diag.suggestions().join(", ")
        ));
    }
    text
}

/// `report` without its trailing newlines, then the diagnostic's own trailing
/// line when it carries one.
pub(crate) fn with_trailing_line(diag: &Diagnostic, report: &str) -> String {
    let mut text = report.trim_end_matches('\n').to_string();
    if let Some(line) = diag.trailing_line() {
        text.push('\n');
        text.push_str(line);
    }
    text
}

/// `NAME: line N: message`, the way a POSIX shell locates a syntax error.
///
/// A file is named by its path; the command line and `eval` take bash's
/// `fsh: -c:` and `fsh: eval:` forms, and other synthetic sources only the
/// shell's name. Without a label the message follows the shell's name.
fn located(diag: &Diagnostic) -> String {
    let Some(label) = diag.labels().first() else {
        return format!("fsh: {}", diag.message());
    };
    let line = label.source.position(label.range.offset()).line;
    let name = label.source.name();
    let origin = match name {
        "<command-line>" => "fsh: -c".to_string(),
        "<eval>" => "fsh: eval".to_string(),
        synthetic if synthetic.starts_with('<') => "fsh".to_string(),
        path => path.to_string(),
    };
    format!("{origin}: line {line}: {}", diag.message())
}
