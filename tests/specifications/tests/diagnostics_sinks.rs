// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Each sink writes a diagnostic in its format — the framed human report, the
//! compact line, the code's explanation, one JSON record on one line, POSIX
//! text — honouring its context's glyphs and width, and writes nothing for an
//! allowed diagnostic or a null destination.
//!
//! Every text format ends with the shell's own line — the edit a deferred
//! correction offers. `json` carries it inside the record's `rendered` text
//! rather than after the record, so a record stays one object on one line, and
//! a diagnostic that carries none gains no line anywhere.

use fshell_core::diagnostic::{Code, Diagnostic, ErrorPolicy, Label, PolicyLevel};
use fshell_core::span::{SourceFile, SpanRange};
use fshell_render::{ColorChoice, Destination, RenderContext, RenderFormat, RenderSettings, Sink};
use std::sync::Arc;

const HINT: &str = "press `e` to edit `ll one`";

const TEXT_FORMATS: [RenderFormat; 4] = [
    RenderFormat::Human,
    RenderFormat::Compact,
    RenderFormat::Explain,
    RenderFormat::Posix,
];

fn missing_command() -> Diagnostic {
    Diagnostic::for_code(Code::CommandNotFound, "llll: command not found")
}

fn make_diag() -> Diagnostic {
    Diagnostic::engine(Code::DivisionByZero, "test error occurred")
        .with_label(
            Label::new(
                Arc::new(SourceFile::new("test.fsh", "let x = 1 / 0")),
                SpanRange::new(8, 5),
            )
            .with_text("here"),
        )
        .with_fix_text("let x = 1 / 1")
        .with_suggestion("check your math")
}

/// Settings for a test whose subject is how a sink resolves them.
fn settings(format: RenderFormat) -> RenderSettings {
    RenderSettings {
        format,
        color: ColorChoice::Never,
        ascii: false,
    }
}

/// A buffer sink with fixed glyphs and width, so a pinned report does not
/// depend on the terminal the suite runs on.
fn sink(format: RenderFormat) -> Sink {
    Sink::with_context(
        Destination::Buffer,
        RenderContext::new(format, false, 100, true),
    )
}

fn render(diag: &Diagnostic, format: RenderFormat) -> String {
    sink(format)
        .render(diag, &())
        .expect("a buffer destination writes the report")
}

fn rendered_text(output: &str) -> String {
    let record: serde_json::Value = serde_json::from_str(output).expect("a JSON record");
    record["rendered"]
        .as_str()
        .expect("the record carries its rendered text")
        .to_string()
}

#[test]
fn human_draws_the_source_excerpt_and_the_fix() {
    assert_eq!(
        render(&make_diag(), RenderFormat::Human),
        "error[FSH-MATH-001]: test error occurred\n  \
         ╭▸ test.fsh:1:9\n  \
         │\n\
         1 │ let x = 1 / 0\n  \
         │         ━━━━━ here\n  \
         │\n  \
         ├ help: let x = 1 / 1\n  \
         ╰ help: did you mean check your math?"
    );
}

#[test]
fn compact_is_one_line_naming_the_location_and_code() {
    assert_eq!(
        render(&make_diag(), RenderFormat::Compact),
        "test.fsh:1:9: error[FSH-MATH-001]: test error occurred\n  \
         here\n  \
         help: let x = 1 / 1\n  \
         help: did you mean check your math?"
    );
}

#[test]
fn auto_is_compact_for_a_buffer_and_human_when_asked() {
    assert_eq!(
        Sink::new(Destination::Buffer, settings(RenderFormat::Auto)).format(),
        RenderFormat::Compact
    );
    assert_eq!(
        Sink::new(Destination::Buffer, settings(RenderFormat::Human)).format(),
        RenderFormat::Human
    );
}

#[test]
fn explain_names_the_code_and_the_occurrence() {
    let output = render(&make_diag(), RenderFormat::Explain);
    assert!(output.contains("DivisionByZero: FSH-MATH-001"), "{output}");
    assert!(output.contains("this: test error occurred"), "{output}");
    assert!(output.contains("at: test.fsh:1:9 (here)"), "{output}");
}

#[test]
fn json_is_one_line_with_a_deterministic_rendering() {
    let output = render(&make_diag(), RenderFormat::Json);
    assert!(!output.contains('\n'), "NDJSON is one line: {output}");
    let parsed: serde_json::Value = serde_json::from_str(&output).expect("valid JSON");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["code"], "FSH-MATH-001");
    assert_eq!(parsed["fix"], "let x = 1 / 1");
    assert_eq!(
        rendered_text(&output),
        "error[FSH-MATH-001]: test error occurred\n  \
         ╭▸ test.fsh:1:9\n  \
         │\n\
         1 │ let x = 1 / 0\n  \
         │         ━━━━━ here\n  \
         │\n  \
         ├ help: let x = 1 / 1\n  \
         ╰ help: did you mean check your math?",
        "the rendered text never depends on the terminal: {output}"
    );
    assert_eq!(
        parsed["labels"][0]["line"], 1,
        "the record names the line: {output}"
    );
}

#[test]
fn json_rendered_does_not_depend_on_the_sink() {
    let diag = make_diag();
    let from_buffer = Sink::new(Destination::Buffer, settings(RenderFormat::Json))
        .render(&diag, &())
        .expect("json");
    let from_file = Sink::new(
        Destination::File,
        RenderSettings {
            color: ColorChoice::Always,
            ..settings(RenderFormat::Json)
        },
    )
    .render(&diag, &())
    .expect("json");
    assert_eq!(from_buffer, from_file);
}

#[test]
fn a_coloured_sink_colours_the_severity() {
    let diag = make_diag();
    let plain = render(&diag, RenderFormat::Compact);
    let coloured = Sink::new(
        Destination::Buffer,
        RenderSettings {
            color: ColorChoice::Always,
            ..settings(RenderFormat::Compact)
        },
    )
    .render(&diag, &())
    .expect("compact");
    assert!(!plain.contains('\u{1b}'), "{plain}");
    assert!(coloured.contains("\u{1b}[1;31m"), "{coloured}");
}

#[test]
fn an_ascii_context_draws_no_box_glyphs() {
    let output = Sink::with_context(
        Destination::Buffer,
        RenderContext::new(RenderFormat::Human, false, 100, false),
    )
    .render(&make_diag(), &())
    .expect("a buffer destination writes the report");
    assert!(output.is_ascii(), "{output}");
    assert_eq!(
        output,
        "error[FSH-MATH-001]: test error occurred\n \
         --> test.fsh:1:9\n  \
         |\n\
         1 | let x = 1 / 0\n  \
         |         ^^^^^ here\n  \
         |\n  \
         = help: let x = 1 / 1\n  \
         = help: did you mean check your math?"
    );
}

#[test]
fn posix_writes_exact_plain_located_or_the_whole_report() {
    let exact = Diagnostic::engine(Code::CommandNotFound, "sh: foo: not found");
    assert_eq!(
        render(&exact, RenderFormat::Posix),
        "sh: foo: not found",
        "an exact presentation is the POSIX layer's wording"
    );
    let plain = Diagnostic::engine(Code::FunctionNotFound, "no such function");
    assert_eq!(render(&plain, RenderFormat::Posix), "fsh: no such function");
    let located =
        Diagnostic::engine(Code::DivisionByZero, "division by zero").with_label(Label::new(
            Arc::new(SourceFile::new("run.fsh", "echo a\n1 / 0\n")),
            SpanRange::new(7, 5),
        ));
    assert_eq!(
        render(&located, RenderFormat::Posix),
        "run.fsh: line 2: division by zero",
        "arithmetic fails at a line, as in any shell"
    );
    let unlocated = Diagnostic::engine(Code::DivisionByZero, "division by zero");
    assert_eq!(
        render(&unlocated, RenderFormat::Posix),
        "fsh: division by zero",
        "without a label the shell's name introduces the message"
    );
    let native = Diagnostic::engine(Code::SyntaxError, "unexpected token");
    assert_eq!(
        render(&native, RenderFormat::Posix),
        "error[FSH-PARSE-002]: unexpected token",
        "a code POSIX has no notion of keeps its report"
    );
}

#[test]
fn a_suppressed_diagnostic_writes_nothing() {
    let diag = Diagnostic::warning(Code::LintEmptyStage, "trailing pipe");
    let mut policy = ErrorPolicy::default();
    policy
        .set(Code::LintEmptyStage, PolicyLevel::Allow)
        .expect("an advisory code");
    for format in [
        RenderFormat::Human,
        RenderFormat::Compact,
        RenderFormat::Explain,
        RenderFormat::Json,
        RenderFormat::Posix,
    ] {
        assert!(
            sink(format).render(&diag, &policy).is_none(),
            "{format} wrote an allowed diagnostic"
        );
    }
}

#[test]
fn a_null_destination_writes_nothing() {
    let null = Sink::new(Destination::Null, settings(RenderFormat::Compact));
    assert!(null.render(&make_diag(), &()).is_none());
}

#[test]
fn a_label_outside_the_first_source_keeps_its_location() {
    let first = Arc::new(SourceFile::new("first.fsh", "let x = 1\n"));
    let second = Arc::new(SourceFile::new("second.fsh", "let y = 2\n"));
    let diag = Diagnostic::engine(Code::TypeError, "mismatch")
        .with_label(Label::new(first, SpanRange::new(4, 1)).with_text("first"))
        .with_label(Label::new(second, SpanRange::new(4, 1)).with_text("second"));
    assert_eq!(
        render(&diag, RenderFormat::Human),
        "error[FSH-TYPE-001]: mismatch\n  \
         ╭▸ first.fsh:1:5\n  \
         │\n\
         1 │ let x = 1\n  \
         │     ━ first\n  \
         │\n  \
         ⸬  second.fsh:1:5\n  \
         │\n\
         1 │ let y = 2\n  \
         ╰╴    ━ second"
    );
}

#[test]
fn a_cause_and_a_related_report_reach_both_line_formats() {
    let cause = Diagnostic::engine(Code::DivisionByZero, "the cause");
    let related = Diagnostic::engine(Code::TypeError, "the related");
    let diag = Diagnostic::engine(Code::General, "the failure")
        .with_cause(cause)
        .with_related(related);
    for format in [RenderFormat::Human, RenderFormat::Compact] {
        let output = render(&diag, format);
        assert!(output.contains("the cause"), "{format}: {output}");
        assert!(output.contains("the related"), "{format}: {output}");
    }
}

#[test]
fn the_human_report_trims_a_wide_source_line_and_never_wraps_the_message() {
    let diag = Diagnostic::engine(
        Code::VariableNotFound,
        "cannot find a variable with this name in the current scope of the running script",
    )
    .with_label(
        Label::new(
            Arc::new(SourceFile::new(
                "wide.fsh",
                "let total = alpha_variable + beta_variable + gamma_variable + delta_variable\n",
            )),
            SpanRange::new(45, 14),
        )
        .with_text("declared nowhere"),
    );
    let output = Sink::with_context(
        Destination::Buffer,
        RenderContext::new(RenderFormat::Human, false, 40, true),
    )
    .render(&diag, &())
    .expect("a buffer destination writes the report");
    assert_eq!(
        output,
        "error[FSH-SCOPE-001]: cannot find a variable with this name in the current scope of the running script\n  \
         ╭▸ wide.fsh:1:46\n  \
         │\n\
         1 │ …riable + gamma_variable + delta_va…\n  \
         ╰╴          ━━━━━━━━━━━━━━ declared nowhere"
    );
}

#[test]
fn cause_rendering_stops_at_the_display_depth() {
    let mut diag = Diagnostic::engine(Code::General, "level 11");
    for level in (0..11).rev() {
        diag = Diagnostic::engine(Code::General, format!("level {level}")).with_cause(diag);
    }
    let output = render(&diag, RenderFormat::Compact);
    assert!(output.contains("level 0"), "{output}");
    assert!(output.contains("level 8"), "{output}");
    assert!(
        !output.contains("level 9"),
        "a person reads a bounded chain: {output}"
    );
}

#[test]
fn posix_text_locates_a_syntax_error_by_file_and_line() {
    let located = |name: &str| {
        let source = Arc::new(SourceFile::new(name, "echo a\nif ) then\n"));
        let diag = Diagnostic::engine(Code::PosixSyntaxError, "syntax error")
            .with_label(Label::new(source, SpanRange::new(10, 1)));
        render(&diag, RenderFormat::Posix)
    };
    assert_eq!(located("lib.sh"), "lib.sh: line 2: syntax error");
    assert_eq!(located("<command-line>"), "fsh: -c: line 2: syntax error");
    assert_eq!(located("<eval>"), "fsh: eval: line 2: syntax error");
    assert_eq!(located("<stdin>"), "fsh: line 2: syntax error");
    let unlocated = Diagnostic::engine(Code::PosixSyntaxError, "syntax error");
    assert_eq!(render(&unlocated, RenderFormat::Posix), "fsh: syntax error");
}

#[test]
fn every_text_format_ends_with_the_trailing_line() {
    for format in TEXT_FORMATS {
        let output = render(&missing_command().with_trailing_line(HINT), format);
        assert_eq!(output.lines().last(), Some(HINT), "{format}: {output}");
        assert_eq!(output.matches(HINT).count(), 1, "{format}: {output}");
    }
}

#[test]
fn a_json_record_carries_the_trailing_line_inside_rendered() {
    let output = render(
        &missing_command().with_trailing_line(HINT),
        RenderFormat::Json,
    );
    assert_eq!(
        output.lines().count(),
        1,
        "NDJSON is one object per line: {output}"
    );
    let rendered = rendered_text(&output);
    assert!(rendered.ends_with(&format!("\n{HINT}")), "{rendered}");
    assert_eq!(rendered.matches(HINT).count(), 1, "{rendered}");
}

#[test]
fn a_diagnostic_without_a_trailing_line_gains_none_in_any_format() {
    for format in TEXT_FORMATS {
        let plain = render(&missing_command(), format);
        let hinted = render(&missing_command().with_trailing_line(HINT), format);
        assert!(!plain.contains(HINT), "{format}: {plain}");
        assert_eq!(
            hinted.strip_suffix(&format!("\n{HINT}")),
            Some(plain.as_str()),
            "{format} wrote more than the line: {hinted}"
        );
    }
    let plain = rendered_text(&render(&missing_command(), RenderFormat::Json));
    let hinted = rendered_text(&render(
        &missing_command().with_trailing_line(HINT),
        RenderFormat::Json,
    ));
    assert!(!plain.contains(HINT), "{plain}");
    assert_eq!(
        hinted.strip_suffix(&format!("\n{HINT}")),
        Some(plain.as_str()),
        "the record wrote more than the line: {hinted}"
    );
}
