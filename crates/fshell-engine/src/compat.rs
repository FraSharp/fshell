// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native-only semantic checks that remain relevant after dispatch.
//!
//! Routing no longer asks "can native also give this POSIX meaning?" — the
//! shell grammar owns every shared construct. The one planner check that
//! survives is `exec` with no command: its redirections mutate the shell
//! itself, which the native pipeline model cannot persist.

use fshell_core::ast::{Pipeline, PipelineStage};

/// Whether this is a standalone `exec` carrying redirections.
///
/// With a command, `exec` runs it; inside a pipeline, its redirections belong
/// to the subshell. Only the bare form changes the shell itself.
pub(crate) fn exec_shell_redirection(pipeline: &Pipeline) -> bool {
    if !pipeline.boundaries.is_empty() {
        return false;
    }
    let mut exec_without_command = false;
    let mut has_redirection = false;
    for stage in &pipeline.stages {
        match stage {
            PipelineStage::CommandCall { name, args, .. } => {
                if name != "exec" || !args.is_empty() {
                    return false;
                }
                exec_without_command = true;
            }
            PipelineStage::Write { .. }
            | PipelineStage::Read { .. }
            | PipelineStage::FdRedirect { .. }
            | PipelineStage::Heredoc { .. }
            | PipelineStage::HereString { .. } => has_redirection = true,
            _ => return false,
        }
    }
    exec_without_command && has_redirection
}

#[cfg(test)]
#[expect(clippy::panic, reason = "Test failure assertions intentionally panic")]
mod tests {
    use super::*;
    use fshell_core::Parser;

    fn is_shell_redirection(script: &str) -> bool {
        let stmts = Parser::new(script)
            .parse_statements()
            .unwrap_or_else(|error| panic!("{script:?} should parse: {error}"));
        let fshell_core::Stmt::Expr(expr) = stmts[0].unpack() else {
            panic!("expected an expression statement");
        };
        let fshell_core::Expr::Pipeline(pipeline) = expr.unpack() else {
            panic!("expected a pipeline");
        };
        exec_shell_redirection(pipeline)
    }

    #[test]
    fn exec_with_redirections_changes_the_shell() {
        assert!(is_shell_redirection("exec > out.txt"));
        assert!(is_shell_redirection("exec 2>&1"));
        assert!(is_shell_redirection("exec < in.txt"));
        assert!(!is_shell_redirection("exec ls > out.txt"));
        assert!(!is_shell_redirection("exec > out.txt | cat"));
        assert!(!is_shell_redirection("exec"));
    }
}
