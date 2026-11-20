// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_core::Val;
use fshell_core::diagnostic::{Code, Diagnostic};
use fshell_core::span::Span;

/// Outcome of evaluating a statement.
///
/// Control-flow effects (`break`, `continue`, `return`, `exit`, logical
/// false) are values, not errors: they travel through the `Ok` channel of
/// `Result<Flow, EngineError>` so error handling (try/catch, rendering,
/// `$last_error`) can never confuse them with failures, and so control
/// decisions never inspect error text.
#[derive(Debug, Clone, PartialEq)]
pub enum Flow {
    /// Statement completed; execution continues.
    Normal,
    /// Logical `false` (a failed `test`, a filter that dropped everything):
    /// exit code 1, never rendered as an error line. Consumed by `&&`/`||`,
    /// `if`, and `$?` plumbing.
    ConditionFalse,
    /// `break` — caught by the innermost enclosing loop. Each transfer
    /// carries where it was written, for the report when nothing catches it.
    Break(Option<Span>),
    /// `continue` — caught by the innermost enclosing loop.
    Continue(Option<Span>),
    /// `return <val>` — caught by the enclosing function body.
    Return(Val, Option<Span>),
    /// `exit <code>` — propagates to the REPL or script driver.
    Exit(i32),
    /// The shell itself was interrupted: status 130, no report, and no
    /// `catch` clause may swallow it.
    Interrupted,
}

impl Flow {
    pub fn is_normal(&self) -> bool {
        matches!(self, Flow::Normal)
    }

    /// Whether this outcome ends the current evaluation.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Flow::Exit(_) | Flow::Interrupted)
    }

    /// The error for a `break`, `continue` or `return` that reached
    /// `context` with no loop or function to end, such as the top level of a
    /// script, labelled where the transfer was written. `None` for outcomes
    /// that are not strays.
    pub fn stray_diagnostic(&self, context: &str) -> Option<Diagnostic> {
        let (keyword, span) = match self {
            Flow::Break(span) => ("break", span),
            Flow::Continue(span) => ("continue", span),
            Flow::Return(_, span) => ("return", span),
            Flow::Normal | Flow::ConditionFalse | Flow::Exit(_) | Flow::Interrupted => return None,
        };
        let help = match keyword {
            "return" => "`return` ends a function; to end a script, use `exit`",
            _ => "`break` and `continue` only work inside a `for` or `while` loop",
        };
        Some(
            Diagnostic::engine(
                Code::StrayControlFlow,
                format!("stray `{keyword}` {context}"),
            )
            .with_help(help)
            .maybe_with_span(span.clone()),
        )
    }

    /// Record where a control transfer was written, unless an inner
    /// statement already did: the innermost location is the keyword's own.
    pub fn located(self, at: Option<&Span>) -> Flow {
        match self {
            Flow::Break(None) => Flow::Break(at.cloned()),
            Flow::Continue(None) => Flow::Continue(at.cloned()),
            Flow::Return(value, None) => Flow::Return(value, at.cloned()),
            other => other,
        }
    }
}
