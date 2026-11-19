// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::diagnostic::{Code, Diagnostic, ErrorPolicy, Label, PolicyLevel};
use fshell_core::span::{SourceFile, SpanRange};
use fshell_render::{ColorChoice, Destination, RenderFormat, RenderSettings, Sink};
use std::sync::Arc;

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

fn sink(format: RenderFormat) -> Sink {
    Sink::new(
        Destination::Buffer,
        RenderSettings {
            format,
            color: ColorChoice::Never,
            ascii: false,
        },
    )
}

fn render(diag: &Diagnostic, format: RenderFormat) -> String {
    sink(format).render(diag, &()).expect("a buffer writes")
}

#[test]
fn human_draws_the_source_excerpt_and_the_fix() {
    let output = render(&make_diag(), RenderFormat::Human);
    assert!(output.contains("test error occurred"), "{output}");
    assert!(output.contains("fix: let x = 1 / 1"), "{output}");
    assert!(output.contains("let x = 1 / 0"), "{output}");
    assert!(output.contains("FSH-MATH-001"), "{output}");
}

#[test]
fn compact_is_one_line_naming_the_location_and_code() {
    let output = render(&make_diag(), RenderFormat::Compact);
    let head = output.lines().next().expect("a first line");
    assert_eq!(
        head,
        "test.fsh:1:9: error[FSH-MATH-001]: test error occurred"
    );
    assert!(output.contains("  test.fsh:1:9: here"), "{output}");
}

#[test]
fn auto_is_compact_for_a_buffer_and_human_when_asked() {
    let auto = sink(RenderFormat::Auto);
    assert_eq!(auto.format(), RenderFormat::Compact);
    let explicit = sink(RenderFormat::Human);
    assert_eq!(explicit.format(), RenderFormat::Human);
    assert!(render(&make_diag(), RenderFormat::Human).contains('×'));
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
    let rendered = parsed["rendered"].as_str().expect("rendered text");
    assert!(rendered.contains("test error occurred"), "{rendered}");
    assert!(rendered.contains('×'), "{rendered}");
    assert!(!rendered.contains('\u{1b}'), "{rendered}");
    assert_eq!(
        parsed["labels"][0]["line"], 1,
        "the record names the line: {output}"
    );
}

#[test]
fn json_rendered_does_not_depend_on_the_sink() {
    let diag = make_diag();
    let from_buffer = sink(RenderFormat::Json).render(&diag, &()).expect("json");
    let from_file = Sink::new(
        Destination::File,
        RenderSettings {
            format: RenderFormat::Json,
            color: ColorChoice::Always,
            ascii: false,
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
            format: RenderFormat::Compact,
            color: ColorChoice::Always,
            ascii: false,
        },
    )
    .render(&diag, &())
    .expect("compact");
    assert!(!plain.contains('\u{1b}'), "{plain}");
    assert!(coloured.contains("\u{1b}[1;31m"), "{coloured}");
}

#[test]
fn an_ascii_context_draws_no_box_glyphs() {
    let context = fshell_render::RenderContext::new(RenderFormat::Human, false, 80, false);
    let sink = Sink::with_context(Destination::Buffer, context);
    let output = sink.render(&make_diag(), &()).expect("a buffer writes");
    assert!(!output.contains('╭'), "{output}");
    assert!(!output.contains('─'), "{output}");
    assert!(output.contains(",-["), "{output}");
}

#[test]
fn posix_exact_is_the_message_and_plain_carries_the_shell_name() {
    let exact = Diagnostic::engine(Code::CommandNotFound, "sh: foo: not found");
    assert_eq!(
        render(&exact, RenderFormat::Posix),
        "sh: foo: not found",
        "an exact presentation is the POSIX layer's wording"
    );
    let plain = Diagnostic::engine(Code::FunctionNotFound, "no such function");
    assert_eq!(render(&plain, RenderFormat::Posix), "fsh: no such function");
    let native = Diagnostic::engine(Code::DivisionByZero, "division by zero");
    assert!(
        render(&native, RenderFormat::Posix).contains('×'),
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
    let null = Sink::new(
        Destination::Null,
        RenderSettings {
            format: RenderFormat::Compact,
            color: ColorChoice::Never,
            ascii: false,
        },
    );
    assert!(null.render(&make_diag(), &()).is_none());
}

#[test]
fn a_label_outside_the_first_source_keeps_its_location() {
    let first = Arc::new(SourceFile::new("first.fsh", "let x = 1\n"));
    let second = Arc::new(SourceFile::new("second.fsh", "let y = 2\n"));
    let diag = Diagnostic::engine(Code::TypeError, "mismatch")
        .with_label(Label::new(first, SpanRange::new(4, 1)).with_text("first"))
        .with_label(Label::new(second, SpanRange::new(4, 1)).with_text("second"));
    let output = render(&diag, RenderFormat::Human);
    assert!(output.contains("second.fsh:1:5: second"), "{output}");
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
fn the_human_report_wraps_at_the_context_width() {
    let diag = Diagnostic::engine(
        Code::General,
        "a message long enough to need wrapping when the context is narrow indeed",
    )
    .with_help("a help line that is also long enough to wrap in a narrow context");
    let narrow = Sink::with_context(
        Destination::Buffer,
        fshell_render::RenderContext::new(RenderFormat::Human, false, 40, true),
    )
    .render(&diag, &())
    .expect("a buffer writes");
    let wide = Sink::with_context(
        Destination::Buffer,
        fshell_render::RenderContext::new(RenderFormat::Human, false, 200, true),
    )
    .render(&diag, &())
    .expect("a buffer writes");
    for line in narrow.lines() {
        assert!(
            line.chars().count() <= 40,
            "a narrow line exceeds its width: {line:?}"
        );
    }
    assert!(
        wide.lines().count() < narrow.lines().count(),
        "a wider context uses fewer lines: narrow={narrow:?} wide={wide:?}"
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
