// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The one-line form, for a pipe, a file and the data path.
//!
//! `source:line:column: severity[code]: message`, then the labels, notes and
//! help indented under it. It carries the same facts as the human report
//! without drawing a frame.

use crate::context::RenderContext;
use fshell_core::diagnostic::{Diagnostic, PolicyLookup, Severity};

/// How deep a chain of causes and related reports is written. The record keeps
/// the whole chain; a log line reads a bounded one.
const MAX_DEPTH: u8 = 8;

pub(crate) fn render(
    diag: &Diagnostic,
    severity: Severity,
    context: RenderContext,
    policy: &dyn PolicyLookup,
) -> String {
    let mut writer = Writer {
        output: String::new(),
        context,
        policy,
    };
    writer.push(diag, severity, 0, "");
    writer.output
}

struct Writer<'a> {
    output: String,
    context: RenderContext,
    policy: &'a dyn PolicyLookup,
}

impl Writer<'_> {
    fn push(&mut self, diag: &Diagnostic, severity: Severity, depth: u8, indent: &str) {
        let (c_severity, c_dim, c_reset) = if self.context.color() {
            let severity = match severity {
                Severity::Error => "\x1b[1;31m",
                Severity::Warning => "\x1b[1;33m",
                Severity::Note | Severity::Help => "\x1b[1;36m",
            };
            (severity, "\x1b[2m", "\x1b[0m")
        } else {
            ("", "", "")
        };

        let severity_tag = format!("{c_severity}{severity}{c_reset}");
        let code = diag.code().code_str();
        match location(diag) {
            Some(at) => self.output.push_str(&format!(
                "{indent}{at}: {severity_tag}[{code}]: {}\n",
                diag.message()
            )),
            None => self.output.push_str(&format!(
                "{indent}{severity_tag}[{code}]: {}\n",
                diag.message()
            )),
        }

        let inner = format!("{indent}  ");
        let header = location(diag);
        for label in diag.labels() {
            if let Some(text) = &label.text {
                let at = label_location(label);
                if header.as_deref() == Some(at.as_str()) {
                    self.output.push_str(&format!("{inner}{text}\n"));
                } else {
                    self.output.push_str(&format!("{inner}{at}: {text}\n"));
                }
            }
        }
        let mut shown: Vec<String> = diag.help().map(str::to_string).into_iter().collect();
        let mut push_detail = |output: &mut String, label: &str, text: &str| {
            if shown.iter().any(|shown| shown == text) {
                return;
            }
            shown.push(text.to_string());
            output.push_str(&format!("{inner}{c_dim}{label}:{c_reset} {text}\n"));
        };
        for note in diag.notes() {
            push_detail(&mut self.output, "note", note);
        }
        if let Some(help) = diag.help() {
            self.output
                .push_str(&format!("{inner}{c_dim}help:{c_reset} {help}\n"));
        }
        for fix in diag.fixes() {
            push_detail(&mut self.output, "help", fix.description.as_str());
        }
        if !diag.suggestions().is_empty() {
            let text = format!("did you mean {}?", diag.suggestions().join(", "));
            push_detail(&mut self.output, "help", text.as_str());
        }
        if depth >= MAX_DEPTH {
            return;
        }
        if let Some(cause) = diag.cause() {
            self.output
                .push_str(&format!("{inner}{c_dim}cause:{c_reset}\n"));
            self.push(
                cause,
                cause.classify(self.policy).severity,
                depth + 1,
                &inner,
            );
        }
        for related in diag.related() {
            self.output
                .push_str(&format!("{inner}{c_dim}related:{c_reset}\n"));
            self.push(
                related,
                related.classify(self.policy).severity,
                depth + 1,
                &inner,
            );
        }
    }
}

fn location(diag: &Diagnostic) -> Option<String> {
    diag.labels().first().map(label_location)
}

fn label_location(label: &fshell_core::diagnostic::Label) -> String {
    let position = label.source.position(label.range.offset());
    format!(
        "{}:{}:{}",
        label.source.name(),
        position.line,
        position.column
    )
}
