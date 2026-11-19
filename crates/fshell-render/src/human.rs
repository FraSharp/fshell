// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The framed human report: a source excerpt, its labels, help, cause and
//! related diagnostics.

use crate::context::RenderContext;
use fshell_core::diagnostic::{Diagnostic, Label, PolicyLookup, Severity};
use fshell_core::span::SourceFile;
use miette::GraphicalReportHandler;

/// How deep a chain of causes and related reports is drawn. The record keeps
/// the whole chain; a person reads a bounded one.
const MAX_DEPTH: u8 = 8;

pub(crate) fn render(
    diag: &Diagnostic,
    severity: Severity,
    context: RenderContext,
    policy: &dyn PolicyLookup,
) -> String {
    let view = View::new(diag, severity, policy, 0);
    let theme = match (context.color(), context.unicode()) {
        (true, true) => miette::GraphicalTheme::unicode(),
        (true, false) => miette::GraphicalTheme::ascii(),
        (false, true) => miette::GraphicalTheme::unicode_nocolor(),
        (false, false) => miette::GraphicalTheme::none(),
    };
    let handler = GraphicalReportHandler::new()
        .with_theme(theme)
        .with_cause_chain()
        .with_show_related_as_nested(true)
        .with_width(context.width());
    let mut output = String::new();
    let _ = handler.render_report(&mut output, &view);
    push_details(&mut output, diag, context);
    output
}

/// What miette does not draw: notes, a concrete fix, suggestions and the code's
/// documentation.
fn push_details(output: &mut String, diag: &Diagnostic, context: RenderContext) {
    let (c_dim, c_yellow, c_green, c_reset) = if context.color() {
        ("\x1b[2m", "\x1b[1;33m", "\x1b[1;32m", "\x1b[0m")
    } else {
        ("", "", "", "")
    };
    let mut shown: Vec<String> = diag.help().map(str::to_string).into_iter().collect();
    let mut push = |output: &mut String, label: &str, style: &str, text: &str| {
        if shown.iter().any(|shown| shown == text) {
            return;
        }
        shown.push(text.to_string());
        output.push_str(&format!("  {style}{label}:{c_reset} {text}\n"));
    };
    for note in diag.notes() {
        push(output, "note", c_dim, note);
    }
    if let Some(fix) = diag.fix() {
        push(output, "fix", c_green, fix);
    }
    if !diag.suggestions().is_empty() {
        let text = diag.suggestions().join(", ");
        push(output, "did you mean", c_yellow, text.as_str());
    }
    let Some(primary) = diag.labels().first().map(|label| &label.source) else {
        return;
    };
    for label in diag.labels() {
        if &label.source == primary {
            continue;
        }
        let position = label.source.position(label.range.offset());
        let text = match &label.text {
            Some(text) => format!(
                "{}:{}:{}: {text}",
                label.source.name(),
                position.line,
                position.column
            ),
            None => format!(
                "{}:{}:{}",
                label.source.name(),
                position.line,
                position.column
            ),
        };
        push(output, "note", c_dim, text.as_str());
    }
}

#[derive(Debug)]
struct View<'a> {
    diag: &'a Diagnostic,
    severity: Severity,
    source: Option<miette::NamedSource<String>>,
    source_file: Option<&'a SourceFile>,
    related: Vec<View<'a>>,
    cause: Option<Box<View<'a>>>,
}

impl<'a> View<'a> {
    fn new(diag: &'a Diagnostic, severity: Severity, policy: &dyn PolicyLookup, depth: u8) -> Self {
        let source_file = diag.labels().first().map(|label| label.source.as_ref());
        let (related, cause) = if depth < MAX_DEPTH {
            let related = diag
                .related()
                .iter()
                .map(|related| {
                    View::new(
                        related,
                        related.classify(policy).severity,
                        policy,
                        depth + 1,
                    )
                })
                .collect();
            let cause = diag.cause().map(|cause| {
                Box::new(View::new(
                    cause,
                    cause.classify(policy).severity,
                    policy,
                    depth + 1,
                ))
            });
            (related, cause)
        } else {
            (Vec::new(), None)
        };
        Self {
            diag,
            severity,
            source: source_file.map(|source| {
                miette::NamedSource::new(source.name(), source.source_text().to_string())
            }),
            source_file,
            related,
            cause,
        }
    }
}

impl std::fmt::Display for View<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.diag.message())
    }
}

impl std::error::Error for View<'_> {}

impl miette::Diagnostic for View<'_> {
    fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        Some(Box::new(self.diag.code().code_str()))
    }

    fn severity(&self) -> Option<miette::Severity> {
        Some(match self.severity {
            Severity::Error => miette::Severity::Error,
            Severity::Warning => miette::Severity::Warning,
            Severity::Note | Severity::Help => miette::Severity::Advice,
        })
    }

    fn help<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        self.diag
            .help()
            .map(|help| Box::new(help) as Box<dyn std::fmt::Display + 'a>)
    }

    fn labels<'a>(&'a self) -> Option<Box<dyn Iterator<Item = miette::LabeledSpan> + 'a>> {
        let source = self.source_file?;
        let labels: Vec<miette::LabeledSpan> = self
            .diag
            .labels()
            .iter()
            .filter(|label| label.source.as_ref() == source)
            .map(|label| {
                let (offset, len) = marker_range(label);
                miette::LabeledSpan::new_with_span(label.text.clone(), (offset, len))
            })
            .collect();
        (!labels.is_empty()).then(|| Box::new(labels.into_iter()) as Box<dyn Iterator<Item = _>>)
    }

    fn source_code(&self) -> Option<&dyn miette::SourceCode> {
        self.source
            .as_ref()
            .map(|source| source as &dyn miette::SourceCode)
    }

    fn related<'a>(&'a self) -> Option<Box<dyn Iterator<Item = &'a dyn miette::Diagnostic> + 'a>> {
        (!self.related.is_empty()).then(|| {
            Box::new(
                self.related
                    .iter()
                    .map(|view| view as &dyn miette::Diagnostic),
            ) as Box<dyn Iterator<Item = _>>
        })
    }

    fn diagnostic_source(&self) -> Option<&dyn miette::Diagnostic> {
        self.cause
            .as_deref()
            .map(|cause| cause as &dyn miette::Diagnostic)
    }
}

/// The range miette draws for a label, in offsets local to the source text.
///
/// Miette draws nothing for a zero-width range, so an end-of-input label is
/// widened to the last visible character of its line. The diagnostic keeps the
/// exact zero-width span; only the drawing is widened.
fn marker_range(label: &Label) -> (usize, usize) {
    let source = label.source.as_ref();
    let first = source.text().first_offset();
    let clamped = source.clamp_range(label.range);
    if !clamped.is_empty() {
        return (clamped.offset() - first, clamped.len());
    }
    let text = source.source_text();
    if label.range.offset() != first + text.len() {
        return (clamped.offset() - first, 0);
    }
    let visible = text.trim_end_matches(['\n', '\r']);
    match visible.char_indices().next_back() {
        Some((index, character)) => (index, character.len_utf8()),
        None => (0, 0),
    }
}
