// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The shell's own line after a report — the edit a deferred correction offers
//! — ends that report in every format. `json` carries it inside the record's
//! `rendered` text rather than after the record, so a record stays one object
//! on one line, and a diagnostic that carries none gains no line anywhere.

use fshell_core::diagnostic::{Code, Diagnostic};
use fshell_render::{ColorChoice, Destination, RenderFormat, RenderSettings, Sink};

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

fn render(diag: &Diagnostic, format: RenderFormat) -> String {
    Sink::new(
        Destination::Buffer,
        RenderSettings {
            format,
            color: ColorChoice::Never,
            ascii: false,
        },
    )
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
