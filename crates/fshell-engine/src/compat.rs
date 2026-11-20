// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The native capability table: POSIX semantics native deliberately does not
//! provide, and therefore the inputs auto mode must divert.
//!
//! Its job is narrow, and worth stating precisely: prevent *silent semantic
//! misrouting* — input native accepts but cannot give POSIX meaning. It is not
//! a compatibility analyzer, it does not guess intent beyond the requirement
//! itself, and it is not where native bugs live. `$?` is native-owned and stays
//! native even though native computes it wrongly: that is a fix, not a
//! diversion. A table built from native defects would decay into "prefer POSIX
//! whenever possible" and quietly defeat having native syntax at all.
//!
//! The table grows from observed divergence, one row at a time. A construct
//! absent from it runs natively, and that is the intended default.
//!
//! Deliberately *not* here, with reasons:
//!
//! * **Field splitting of ordinary variables.** `$BAR` where `BAR="a b"` splits
//!   in POSIX and not in native, but the difference depends on the *value*,
//!   which the router cannot see: `$HOME` is the same word and never splits.
//!   Diverting every unquoted expansion would hijack native's own words — a
//!   `Val::List` in argv is deliberately one argument — to fix a case that
//!   cannot be identified statically. The divergence stays recorded in the
//!   suite as a semantic known failure rather than an armed routing row.
//!   `"$@"`/`$*` are different: native has no such parameter at all, so they are
//!   [`PosixRequirement::PosixSpecialParameter`] regardless of any value.
//! * **Process substitution.** Native implements it, so it owns it.
//! * **`$?`.** Native-owned; see above.

use fshell_core::QuoteKind;
use fshell_core::ast::{Expr, Pipeline, PipelineStage, Stmt, StringPart};
use fshell_core::visit::{self, Visit};

/// A POSIX semantic native deliberately does not provide.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PosixRequirement {
    /// The positional-parameter lists `$@` and `$*`.
    ///
    /// Native has no concept of them, so `"$@"` does not expand to the
    /// parameters at all. `$?` is deliberately absent: native models it and
    /// merely gets it wrong.
    PosixSpecialParameter,
    /// `~user`. Native expands `~` and `~/` only, so a bare `~user` reaches
    /// argv unexpanded.
    PosixTildeUser,
    /// `exec` with no command and a redirection applies the redirection to the
    /// shell itself, which outlives the command. Native runs every pipeline
    /// against its own routes and cannot persist one.
    ExecShellRedirection,
}

impl PosixRequirement {
    /// Name used in the routing trace and asserted by the conformance suite.
    pub fn label(self) -> &'static str {
        match self {
            PosixRequirement::PosixSpecialParameter => "PosixSpecialParameter",
            PosixRequirement::PosixTildeUser => "PosixTildeUser",
            PosixRequirement::ExecShellRedirection => "ExecShellRedirection",
        }
    }
}

/// The first POSIX-only requirement `stmts` needs, in source order.
///
/// `None` means native owns this input. Reporting only the first requirement
/// keeps the recorded reason stable and meaningful: one input, one reason.
pub fn required_posix_semantics(stmts: &[Stmt]) -> Option<PosixRequirement> {
    let mut finder = RequirementFinder { found: None };
    visit::walk_stmts(&mut finder, stmts);
    finder.found
}

/// Whether `name` is a parameter native cannot model.
///
/// Only the positional-parameter lists qualify. `$?`, `$#`, `$!`, `$-`, `$$`
/// and the positional `$1`.. are *not* listed: each would need its own row
/// justified by an observed divergence, and `$?` in particular is native-owned.
fn is_unmodelled_parameter(name: &str) -> bool {
    matches!(name, "@" | "*")
}

/// Whether an unquoted word is a `~user` prefix.
///
/// Quoting matters as much as it does in globbing: `'~root'` is literal in
/// POSIX too, so only an unquoted `~` followed by anything but `/` qualifies.
/// `~` and `~/…` are native tilde forms and stay native.
fn is_tilde_user(text: &str) -> bool {
    match text.strip_prefix('~') {
        Some(rest) => !rest.is_empty() && !rest.starts_with('/'),
        None => false,
    }
}

/// Whether the word's first fragment is an unquoted `~user`.
fn word_has_tilde_user(parts: &[StringPart]) -> bool {
    matches!(
        parts.first(),
        Some(StringPart::Lit { text, quote })
            if *quote == QuoteKind::Unquoted && is_tilde_user(text)
    )
}

/// The walk reaches every word and parameter a statement holds. Raw string
/// literals and `PosixBlock` bodies carry nothing to find: the latter run
/// under the POSIX engine by definition.
struct RequirementFinder {
    found: Option<PosixRequirement>,
}

impl RequirementFinder {
    fn record(&mut self, requirement: PosixRequirement) {
        self.found.get_or_insert(requirement);
    }
}

impl Visit for RequirementFinder {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        if self.found.is_none() {
            visit::walk_stmt(self, stmt);
        }
    }

    fn visit_expr(&mut self, expr: &Expr) {
        if self.found.is_some() {
            return;
        }
        match expr {
            Expr::Variable(name) | Expr::VarWithModifier { name, .. } => {
                if is_unmodelled_parameter(name) {
                    self.record(PosixRequirement::PosixSpecialParameter);
                }
            }
            Expr::String(parts) if word_has_tilde_user(parts) => {
                self.record(PosixRequirement::PosixTildeUser);
            }
            // A bare word is unquoted by definition.
            Expr::Ident(word) if is_tilde_user(word) => {
                self.record(PosixRequirement::PosixTildeUser);
            }
            _ => visit::walk_expr(self, expr),
        }
    }

    fn visit_pipeline(&mut self, pipeline: &Pipeline) {
        if self.found.is_some() {
            return;
        }
        if exec_shell_redirection(pipeline) {
            self.record(PosixRequirement::ExecShellRedirection);
        }
        visit::walk_pipeline(self, pipeline);
    }
}

/// Whether this is a standalone `exec` carrying redirections.
///
/// With a command, `exec` runs it; inside a pipeline, its redirections belong
/// to the subshell. Only the bare form changes the shell itself, and only that
/// form needs the POSIX engine to persist it.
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

    fn requirement(script: &str) -> Option<PosixRequirement> {
        let stmts = Parser::new(script)
            .with_source(std::sync::Arc::new(fshell_core::span::SourceFile::eval(
                script,
            )))
            .parse_statements()
            .unwrap_or_else(|e| panic!("{script:?} should parse: {e}"));
        required_posix_semantics(&stmts)
    }

    #[test]
    fn exec_with_redirections_needs_posix() {
        // A bare `exec` carrying a redirection changes the shell itself, which
        // native cannot persist. With a command or inside a pipeline the
        // redirection is scoped to that command, so native keeps those.
        assert_eq!(
            requirement("exec > out.txt"),
            Some(PosixRequirement::ExecShellRedirection)
        );
        assert_eq!(
            requirement("exec 2>&1"),
            Some(PosixRequirement::ExecShellRedirection)
        );
        assert_eq!(
            requirement("exec < in.txt"),
            Some(PosixRequirement::ExecShellRedirection)
        );
        assert_eq!(requirement("exec ls > out.txt"), None);
        assert_eq!(requirement("exec > out.txt | cat"), None);
        assert_eq!(requirement("exec"), None);
    }

    #[test]
    fn positional_parameter_lists_need_posix() {
        assert_eq!(
            requirement("echo \"$@\""),
            Some(PosixRequirement::PosixSpecialParameter)
        );
        assert_eq!(
            requirement("echo $@"),
            Some(PosixRequirement::PosixSpecialParameter)
        );
        assert_eq!(
            requirement("echo \"$*\""),
            Some(PosixRequirement::PosixSpecialParameter)
        );
        assert_eq!(
            requirement("for f in $@ { echo hi }"),
            Some(PosixRequirement::PosixSpecialParameter)
        );
    }

    #[test]
    fn status_parameter_stays_native() {
        // Native owns `$?`; it computes it wrongly, which is a fix, not a
        // diversion. Routing it would hide the bug the suite tracks.
        assert_eq!(requirement("false; emit --stdout \"rc=$?\""), None);
        assert_eq!(requirement("emit --exit 3; echo $?"), None);
    }

    #[test]
    fn ordinary_variables_stay_native() {
        assert_eq!(requirement("argvdump $BAR"), None);
        assert_eq!(requirement("echo \"$HOME\""), None);
        assert_eq!(requirement("let x = 5; echo $x"), None);
        assert_eq!(requirement("argvdump abc"), None);
    }

    #[test]
    fn tilde_user_needs_posix() {
        assert_eq!(
            requirement("echo ~root"),
            Some(PosixRequirement::PosixTildeUser)
        );
        assert_eq!(
            requirement("argvdump ~root/x"),
            Some(PosixRequirement::PosixTildeUser)
        );
    }

    #[test]
    fn native_tilde_forms_stay_native() {
        assert_eq!(requirement("argvdump ~"), None);
        assert_eq!(requirement("argvdump ~/src"), None);
        assert_eq!(requirement("echo a~b"), None);
    }

    #[test]
    fn quoted_tilde_is_not_a_tilde_prefix() {
        // POSIX does not expand a quoted `~` either, so this is native's too.
        assert_eq!(requirement("argvdump '~root'"), None);
        assert_eq!(requirement("argvdump \"~root\""), None);
    }

    #[test]
    fn process_substitution_stays_native() {
        assert_eq!(requirement("argvdump <(echo hi)"), None);
    }

    #[test]
    fn first_requirement_in_source_order_wins() {
        assert_eq!(
            requirement("echo ~root; echo \"$@\""),
            Some(PosixRequirement::PosixTildeUser)
        );
        assert_eq!(
            requirement("echo \"$@\"; echo ~root"),
            Some(PosixRequirement::PosixSpecialParameter)
        );
    }
}
