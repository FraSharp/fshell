// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Linter that emits advisory diagnostics.
//!
//! Lint results are warnings, not failures: the `lint` builtin formats them,
//! and a pipeline that runs them keeps its status.

use crate::diagnostic::{Code, Diagnostic, Label};
use crate::span::{SourceFile, SpanRange};
use crate::{Expr, Parser, Stmt};
use std::sync::Arc;

/// Run the linter on a source string. Returns structured diagnostics.
pub fn lint(source: &str, origin: &str) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let file = Arc::new(SourceFile::new(origin, source));
    check_empty_pipeline(source, &file, &mut diagnostics);
    match Parser::new(source).with_source(file).parse_statements() {
        Err(parse_err) => diagnostics.push(
            Diagnostic::warning(Code::LintParseError, parse_err.to_string())
                .with_severity(crate::diagnostic::Severity::Error)
                .with_help("Check the syntax around this position.")
                .maybe_with_span(Some(parse_err.span())),
        ),
        Ok(stmts) => diagnostics.extend(lint_statements(&stmts)),
    }
    diagnostics
}

/// The advisories a parsed unit carries.
///
/// A caller that already parsed the source, such as the line editor, lints the
/// tree it has. A parse error is the parser's to report, so this takes
/// statements, not text, and cannot disagree with the tree.
pub fn lint_statements(stmts: &[Stmt]) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for stmt in stmts {
        check_stmt(stmt, &mut diagnostics);
    }
    diagnostics
}

/// Detect a trailing `|` with nothing after it (empty pipeline stage).
fn check_empty_pipeline(source: &str, file: &Arc<SourceFile>, diagnostics: &mut Vec<Diagnostic>) {
    let bytes = source.as_bytes();
    if bytes.is_empty() {
        return;
    }
    let mut i = bytes.len();
    loop {
        if i == 0 {
            return;
        }
        i -= 1;
        if bytes[i] == b'|' {
            // Skip `||` (logical or)
            if i > 0 && bytes[i - 1] == b'|' {
                return;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                return;
            }
            let after = i + 1;
            if after >= bytes.len() || bytes[after..].iter().all(|&b| b.is_ascii_whitespace()) {
                diagnostics.push(
                    Diagnostic::warning(
                        Code::LintEmptyStage,
                        "Empty pipeline stage: nothing follows '|'",
                    )
                    .with_help("Remove the trailing `|` or add a command after it.")
                    .with_label(Label::new(Arc::clone(file), SpanRange::new(i, 1))),
                );
            }
            return;
        } else if !bytes[i].is_ascii_whitespace() {
            return;
        }
    }
}

/// Recursively check a statement tree for lint issues.
fn check_stmt(stmt: &Stmt, diagnostics: &mut Vec<Diagnostic>) {
    let inner = stmt.unpack();
    match inner {
        Stmt::Expr(expr) => check_expr(expr, diagnostics),
        Stmt::Let { expr, .. } | Stmt::Assign { expr, .. } | Stmt::Update { expr, .. } => {
            check_expr(expr, diagnostics)
        }
        Stmt::Return(expr) => check_expr(expr, diagnostics),
        Stmt::Exit(Some(expr)) => check_expr(expr, diagnostics),
        Stmt::While { condition, body }
        | Stmt::For {
            iter: condition,
            body,
            ..
        } => {
            check_expr(condition, diagnostics);
            for s in body {
                check_stmt(s, diagnostics);
            }
        }
        Stmt::FnDef { body, .. } => {
            for s in body {
                check_stmt(s, diagnostics);
            }
        }
        Stmt::Match { expr, arms } => {
            check_expr(expr, diagnostics);
            for arm in arms {
                for s in &arm.body {
                    check_stmt(s, diagnostics);
                }
            }
        }
        Stmt::TryCatch {
            try_body,
            catch,
            finally_body,
        } => {
            for s in try_body {
                check_stmt(s, diagnostics);
            }
            if let Some(catch) = catch {
                for s in &catch.body {
                    check_stmt(s, diagnostics);
                }
            }
            if let Some(finally_body) = finally_body {
                for s in finally_body {
                    check_stmt(s, diagnostics);
                }
            }
        }
        Stmt::WithCaps { body, .. } => {
            for s in body {
                check_stmt(s, diagnostics);
            }
        }

        Stmt::ReactiveCellEvery { body, .. } => {
            for s in body {
                check_stmt(s, diagnostics);
            }
        }
        Stmt::Unsafe { body } => {
            for s in body {
                check_stmt(s, diagnostics);
            }
        }
        Stmt::Source { path, .. } => check_expr(path, diagnostics),
        Stmt::On {
            handler: crate::OnHandler::Block(body),
            ..
        } => {
            for s in body {
                check_stmt(s, diagnostics);
            }
        }
        Stmt::Background(stmt) => check_stmt(stmt, diagnostics),
        Stmt::And(a, b) | Stmt::Or(a, b) => {
            check_stmt(a, diagnostics);
            check_stmt(b, diagnostics);
        }
        Stmt::Every { body, .. } => {
            for s in body {
                check_stmt(s, diagnostics);
            }
        }
        _ => {}
    }
}

/// Recursively check expressions for lint issues.
fn check_expr(expr: &Expr, diagnostics: &mut Vec<Diagnostic>) {
    let inner = expr.unpack();
    match inner {
        Expr::If {
            condition,
            then_body,
            else_body,
        } => {
            check_expr(condition, diagnostics);
            for s in then_body {
                check_stmt(s, diagnostics);
            }
            if let Some(body) = else_body {
                for s in body {
                    check_stmt(s, diagnostics);
                }
            }
        }
        Expr::BinaryOp { lhs, rhs, .. } => {
            check_expr(lhs, diagnostics);
            check_expr(rhs, diagnostics);
        }
        Expr::Not(inner) | Expr::Neg(inner) => check_expr(inner, diagnostics),
        Expr::MemberAccess { expr, .. } => check_expr(expr, diagnostics),
        Expr::List(items) => {
            for item in items {
                check_expr(item, diagnostics);
            }
        }
        Expr::Map(entries) => {
            let mut seen: Vec<&str> = Vec::new();
            for (key, value) in entries {
                if seen.contains(&key.as_str()) {
                    let mut diagnostic = Diagnostic::warning(
                        Code::LintDuplicateKey,
                        format!("duplicate key `{key}` in this record; the last value wins"),
                    )
                    .with_help("Remove one of the entries, or give one a different key.");
                    if let Expr::Spanned { span, .. } = expr {
                        diagnostic = diagnostic.maybe_with_span(Some(span.clone()));
                    }
                    diagnostics.push(diagnostic);
                } else {
                    seen.push(key);
                }
                check_expr(value, diagnostics);
            }
        }
        _ => {}
    }
}

/// Convert a byte offset in source text to a 1-based (line, column) pair.
pub fn offset_to_line_col(source: &str, byte_offset: usize) -> (usize, usize) {
    if byte_offset >= source.len() {
        let lines: Vec<&str> = source.split('\n').collect();
        return (lines.len(), 0);
    }
    let mut line = 1;
    let mut col = 1;
    for (i, c) in source.char_indices() {
        if i == byte_offset {
            break;
        }
        if c == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lint_valid_script() {
        let result = lint("ls -la | count", "test");
        assert!(
            result.is_empty(),
            "Expected no diagnostics, got: {result:?}"
        );
    }

    #[test]
    fn test_lint_parse_error() {
        let result = lint("let x =", "test");
        assert_eq!(result[0].severity(), crate::diagnostic::Severity::Error);
        assert_eq!(result[0].code(), crate::diagnostic::Code::LintParseError);
        assert!(!result[0].labels().is_empty());
    }

    #[test]
    fn test_lint_empty_pipeline() {
        let result = lint("echo hello | ", "test");
        let empty = result
            .iter()
            .find(|d| d.message().contains("Empty pipeline"))
            .expect("empty pipeline lint");
        assert_eq!(empty.code(), crate::diagnostic::Code::LintEmptyStage);
        assert_eq!(empty.labels()[0].range, SpanRange::new(11, 1));
    }

    #[test]
    fn a_repeated_record_key_is_an_advisory() {
        let result = lint("let record = { a: 1, a: 2 }", "test");
        assert_eq!(result.len(), 1, "{result:?}");
        assert_eq!(result[0].code(), Code::LintDuplicateKey);
        assert!(
            result[0].message().contains("duplicate key `a`"),
            "{result:?}"
        );
        assert!(!result[0].labels().is_empty(), "the record is located");
    }

    #[test]
    fn test_offset_to_line_col() {
        let source = "line1\nline2\nline3";
        assert_eq!(offset_to_line_col(source, 0), (1, 1));
        assert_eq!(offset_to_line_col(source, 6), (2, 1));
        assert_eq!(offset_to_line_col(source, 12), (3, 1));
    }
}
