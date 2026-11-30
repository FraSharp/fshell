// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

/// The capability a program requires. The action lives in `fshell-core` so the
/// planner, the evaluator and a refusal all name the same type.
pub use fshell_core::CapAction;
use fshell_core::Span;
use serde::{Deserialize, Serialize};

/// One required action and the source location that requires it, so a refusal
/// names both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requirement {
    pub action: CapAction,
    pub span: Span,
}

/// What a program requires before its first side effect.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// The requirements, one entry per place that needs one.
    pub requires: Vec<Requirement>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::{SourceFile, SpanRange};
    use std::path::PathBuf;
    use std::sync::Arc;

    #[test]
    fn a_requirement_round_trips_with_the_span_that_requires_it() {
        let span = Span::new(
            Arc::new(SourceFile::command_line("cat /etc/hosts")),
            SpanRange::new(0, 14),
        );
        let plan = Plan {
            requires: vec![
                Requirement {
                    action: CapAction::ReadFile(PathBuf::from("/etc/hosts")),
                    span: span.clone(),
                },
                Requirement {
                    action: CapAction::ProcessSpawn,
                    span: span.clone(),
                },
            ],
        };
        let encoded = serde_json::to_string(&plan).expect("a plan serializes");
        let decoded: Plan = serde_json::from_str(&encoded).expect("a plan deserializes");
        assert_eq!(decoded, plan);
    }
}
