// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The code's metadata and the occurrence being explained.

use crate::context::RenderContext;
use fshell_core::diagnostic::{Diagnostic, PolicyLookup, RetiredCode};

pub(crate) fn render(
    diag: &Diagnostic,
    context: RenderContext,
    policy: &dyn PolicyLookup,
) -> String {
    let code = diag.code();
    let effective = diag.classify(policy);
    let (c_bold, c_cyan, c_dim, c_reset) = if context.color() {
        ("\x1b[1m", "\x1b[1;36m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "", "")
    };
    let mut output = format!("{c_bold}{}: {}{c_reset}\n", code.name(), code.code_str());
    output.push_str(&format!(
        "  {c_dim}{}, {}, {}{c_reset}\n\n",
        code.category(),
        effective.severity,
        effective.class.as_str(),
    ));
    output.push_str(&format!("  {}\n\n", code.default_description()));
    // A code explained on its own carries its description as the message; an
    // occurrence carries the message the shell wrote for it.
    if diag.message() != code.default_description() {
        output.push_str(&format!("  {c_dim}this:{c_reset} {}\n", diag.message()));
    }
    for label in diag.labels() {
        let position = label.source.position(label.range.offset());
        output.push_str(&format!(
            "  {c_dim}at:{c_reset} {}:{}:{}",
            label.source.name(),
            position.line,
            position.column
        ));
        if let Some(text) = &label.text {
            output.push_str(&format!(" ({text})"));
        }
        output.push('\n');
    }
    if code.live_related().next().is_some() {
        let related: Vec<String> = code
            .live_related()
            .map(|related| format!("{} ({})", related.name(), related.code_str()))
            .collect();
        output.push_str(&format!(
            "  {c_dim}related:{c_reset} {}\n",
            related.join(", ")
        ));
    }
    if let Some(help) = diag.help() {
        output.push_str(&format!("  {c_dim}help:{c_reset} {help}\n"));
    }
    if let Some(fix) = diag.fix() {
        output.push_str(&format!("  {c_dim}fix:{c_reset} {fix}\n"));
    }
    output.push_str(&format!("  {c_cyan}docs:{c_reset} {}\n", code.docs_url()));
    output
}

/// A code the shell no longer reports: its identity, why it left, and what
/// replaced it.
pub(crate) fn render_retired(retired: &RetiredCode, context: RenderContext) -> String {
    let (c_bold, c_dim, c_reset) = if context.color() {
        ("\x1b[1m", "\x1b[2m", "\x1b[0m")
    } else {
        ("", "", "")
    };
    let mut output = format!("{c_bold}{}: {}{c_reset}\n", retired.name, retired.id);
    output.push_str(&format!("  {c_dim}retired{c_reset}\n\n"));
    output.push_str(&format!("  {}\n", retired.reason));
    match retired.replacement {
        Some(replacement) => output.push_str(&format!(
            "  {c_dim}replacement:{c_reset} {} ({})\n",
            replacement.name(),
            replacement.code_str()
        )),
        None => output.push_str(&format!("  {c_dim}replacement:{c_reset} none\n")),
    }
    output
}
