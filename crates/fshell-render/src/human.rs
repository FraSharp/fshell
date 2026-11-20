// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The framed human report: `severity[code]: message`, the source lines its
//! labels point at, then help, notes, a fix, suggestions, and the cause and
//! related diagnostics as reports of their own.

use crate::context::RenderContext;
use annotate_snippets::renderer::DecorStyle;
use annotate_snippets::{AnnotationKind, Group, Level, Patch, Renderer, Snippet};
use fshell_core::diagnostic::{Diagnostic, Fix, Label, LabelStyle, PolicyLookup, Severity};
use fshell_core::span::SourceFile;

/// How deep a chain of causes and related reports is drawn. The record keeps
/// the whole chain; a person reads a bounded one.
const MAX_DEPTH: u8 = 8;

pub(crate) fn render(
    diag: &Diagnostic,
    severity: Severity,
    context: RenderContext,
    policy: &dyn PolicyLookup,
) -> String {
    let mut groups = Vec::new();
    push_report(&mut groups, diag, severity, policy, 0);
    let renderer = if context.color() {
        Renderer::styled()
    } else {
        Renderer::plain()
    };
    let renderer = renderer
        .term_width(context.width())
        .decor_style(if context.unicode() {
            DecorStyle::Unicode
        } else {
            DecorStyle::Ascii
        });
    let mut output = renderer.render(&groups);
    output.push('\n');
    output
}

/// One group per diagnostic: the first is the report itself, then its cause
/// and related diagnostics in the order a reader follows them.
fn push_report<'a>(
    groups: &mut Vec<Group<'a>>,
    diag: &'a Diagnostic,
    severity: Severity,
    policy: &dyn PolicyLookup,
    depth: u8,
) {
    let level = level(severity);
    let title = if depth == 0 {
        level.primary_title(diag.message())
    } else {
        level.secondary_title(diag.message())
    };
    let mut group = Group::with_title(title.id(diag.code().code_str()));
    for snippet in snippets(diag.labels()) {
        group = group.element(snippet);
    }
    let mut shown: Vec<&str> = Vec::new();
    let mut detail = |group: Group<'a>, level: Level<'a>, text: &'a str| {
        if shown.contains(&text) {
            return group;
        }
        shown.push(text);
        group.element(level.message(text))
    };
    for note in diag.notes() {
        group = detail(group, Level::NOTE, note);
    }
    if let Some(help) = diag.help() {
        group = detail(group, Level::HELP, help);
    }
    let (patches, plain): (Vec<&Fix>, Vec<&Fix>) =
        diag.fixes().iter().partition(|fix| !fix.edits.is_empty());
    for fix in plain {
        group = detail(group, Level::HELP, fix.description.as_str());
    }
    if !diag.suggestions().is_empty() {
        let text = format!("did you mean {}?", diag.suggestions().join(", "));
        group = group.element(Level::HELP.message(text));
    }
    groups.push(group);
    for fix in patches {
        groups.push(patch_group(fix));
    }
    if depth >= MAX_DEPTH {
        return;
    }
    if let Some(cause) = diag.cause() {
        push_report(
            groups,
            cause,
            cause.classify(policy).severity,
            policy,
            depth + 1,
        );
    }
    for related in diag.related() {
        push_report(
            groups,
            related,
            related.classify(policy).severity,
            policy,
            depth + 1,
        );
    }
}

/// A fix with concrete edits, drawn as the changed source lines.
fn patch_group(fix: &Fix) -> Group<'_> {
    let mut sources: Vec<&SourceFile> = Vec::new();
    for edit in &fix.edits {
        if !sources.iter().any(|source| *source == edit.source.as_ref()) {
            sources.push(edit.source.as_ref());
        }
    }
    let mut group = Group::with_title(Level::HELP.secondary_title(fix.description.as_str()));
    for source in sources {
        let first = source.text().first_offset();
        let patches = fix
            .edits
            .iter()
            .filter(|edit| edit.source.as_ref() == source)
            .map(|edit| {
                let range = source.clamp_range(edit.range);
                Patch::new(
                    range.offset() - first..range.end() - first,
                    edit.replacement.as_str(),
                )
            });
        group = group.element(
            Snippet::source(source.source_text())
                .line_start(source.text().first_line() as usize)
                .path(source.name())
                .patches(patches),
        );
    }
    group
}

fn level(severity: Severity) -> Level<'static> {
    match severity {
        Severity::Error => Level::ERROR,
        Severity::Warning => Level::WARNING,
        Severity::Note => Level::NOTE,
        Severity::Help => Level::HELP,
    }
}

/// One snippet per source the labels name, in the order the sources first
/// appear.
fn snippets(labels: &[Label]) -> Vec<Snippet<'_, annotate_snippets::Annotation<'_>>> {
    let mut sources: Vec<&SourceFile> = Vec::new();
    for label in labels {
        if !sources
            .iter()
            .any(|source| *source == label.source.as_ref())
        {
            sources.push(label.source.as_ref());
        }
    }
    sources
        .into_iter()
        .map(|source| {
            let first = source.text().first_offset();
            let annotations = labels
                .iter()
                .filter(|label| label.source.as_ref() == source)
                .map(|label| {
                    let range = source.clamp_range(label.range);
                    let kind = match label.style {
                        LabelStyle::Primary => AnnotationKind::Primary,
                        LabelStyle::Secondary => AnnotationKind::Context,
                    };
                    kind.span(range.offset() - first..range.end() - first)
                        .label(label.text.as_deref())
                });
            Snippet::source(source.source_text())
                .line_start(source.text().first_line() as usize)
                .path(source.name())
                .fold(true)
                .annotations(annotations)
        })
        .collect()
}
