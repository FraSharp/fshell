// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What the shell can tell about a line before it runs.
//!
//! The line is parsed by the engine that would run it, exactly as the prompt
//! routes it: the native parser first, then the POSIX parser for input native
//! refuses and POSIX accepts. The words get the roles that parser gave them,
//! each command name is looked up the way dispatch would look it up, and every
//! pipeline is checked against the record shapes its producers declare. An
//! editor colours and underlines from this, so what it shows cannot disagree
//! with what pressing Enter does.

use crate::frontend::{InputClass, InterpMode, classify_inspection};
use crate::{Env, PosixSyntax};
use fshell_core::diagnostic::Diagnostic;
use fshell_core::span::{SourceFile, SpanRange};
use fshell_core::syntax::{SyntaxClass, SyntaxSpan};
use fshell_core::visit::{self, Visit};
use fshell_core::{MatchPattern, Pipeline, Stmt, ValidationResult};
use fshell_hash::FxHashSet;
use std::path::Path;
use std::sync::Arc;

/// What a line would do, worked out without running it.
#[derive(Debug, Clone)]
pub struct LineAnalysis {
    /// Whether the line is complete, waits for more input, or cannot run.
    pub class: InputClass,
    /// The engine that would run the line, when one would.
    pub engine: Option<Engine>,
    /// The classified words, in source order.
    pub words: Vec<Word>,
    /// Everything that would stop the line before any of it ran.
    pub problems: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    Native,
    Posix,
}

/// A word of the line and the role it has there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Word {
    pub range: SpanRange,
    pub role: Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Keyword,
    /// The verb of a native record stage.
    Stage,
    Command(CommandKind),
}

/// What a command name resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandKind {
    Function,
    Alias,
    Builtin,
    /// An executable on `PATH`, or the file a path names.
    External,
    /// A name only known once the line runs, such as `$tool`.
    Dynamic,
    /// Nothing by that name exists.
    Missing,
}

impl LineAnalysis {
    fn empty() -> Self {
        Self {
            class: InputClass::Complete,
            engine: None,
            words: Vec::new(),
            problems: Vec::new(),
        }
    }
}

/// Analyse `source` as the prompt would run it in `env`.
pub fn analyse_line(source: Arc<SourceFile>, env: &Env) -> LineAnalysis {
    let input = source.source_text();
    if input.trim().is_empty() {
        return LineAnalysis::empty();
    }
    let mode = env.options.read().interp_mode;
    if mode == InterpMode::Posix {
        return posix_line(source, env).unwrap_or_else(LineAnalysis::empty);
    }
    let native = fshell_core::analyse_input(Arc::clone(&source));
    let words = resolve(&native.syntax, input, env);
    match native.inspection.result {
        ValidationResult::Complete => {
            let statements = native.statements.unwrap_or_default();
            if mode == InterpMode::Auto
                && crate::compat::required_posix_semantics(&statements).is_some()
                && let Some(posix) = posix_line(Arc::clone(&source), env)
            {
                return posix;
            }
            LineAnalysis {
                class: InputClass::Complete,
                engine: Some(Engine::Native),
                words,
                problems: shape_problems(&statements, env),
            }
        }
        ValidationResult::Incomplete { prompt_hint } => LineAnalysis {
            class: InputClass::Incomplete { hint: prompt_hint },
            engine: None,
            words,
            problems: Vec::new(),
        },
        ValidationResult::Invalid { ref message, .. } => {
            let class = if mode == InterpMode::Native {
                InputClass::Invalid {
                    message: message.clone(),
                }
            } else {
                classify_inspection(input, native.inspection)
            };
            match class {
                InputClass::Invalid { .. } => LineAnalysis {
                    class,
                    engine: None,
                    words,
                    problems: native
                        .error
                        .iter()
                        .map(|error| error.diagnostic())
                        .collect(),
                },
                InputClass::Complete => posix_line(source, env).unwrap_or_else(LineAnalysis::empty),
                InputClass::Incomplete { .. } => LineAnalysis {
                    class,
                    engine: None,
                    words: posix_line(source, env)
                        .map(|posix| posix.words)
                        .unwrap_or_default(),
                    problems: Vec::new(),
                },
            }
        }
    }
}

fn posix_line(source: Arc<SourceFile>, env: &Env) -> Option<LineAnalysis> {
    let input = source.source_text().to_string();
    let posix = crate::analyse_posix(source)?;
    let words = resolve(&posix.words, &input, env);
    Some(match posix.syntax {
        PosixSyntax::Complete => LineAnalysis {
            class: InputClass::Complete,
            engine: Some(Engine::Posix),
            words,
            problems: Vec::new(),
        },
        PosixSyntax::Incomplete => LineAnalysis {
            class: InputClass::Incomplete { hint: "posix" },
            engine: None,
            words,
            problems: Vec::new(),
        },
        PosixSyntax::Invalid => LineAnalysis {
            class: InputClass::Invalid {
                message: posix
                    .error
                    .as_ref()
                    .map(|error| error.message().to_string())
                    .unwrap_or_default(),
            },
            engine: None,
            words,
            problems: posix.error.into_iter().collect(),
        },
    })
}

fn resolve(syntax: &[SyntaxSpan], input: &str, env: &Env) -> Vec<Word> {
    syntax
        .iter()
        .map(|span| Word {
            range: span.range,
            role: match span.class {
                SyntaxClass::Keyword => Role::Keyword,
                SyntaxClass::Stage => Role::Stage,
                SyntaxClass::Command => Role::Command(command_kind(
                    input
                        .get(span.range.offset()..span.range.end())
                        .unwrap_or_default(),
                    env,
                )),
            },
        })
        .collect()
}

/// What `name` would run, looked up in dispatch order.
pub fn command_kind(name: &str, env: &Env) -> CommandKind {
    if name.starts_with('$') {
        return CommandKind::Dynamic;
    }
    if env.fns.read().contains_key(name) {
        return CommandKind::Function;
    }
    if env.get_alias(name).is_some() {
        return CommandKind::Alias;
    }
    if env.get_builtin(name).is_some()
        || env.get_async_builtin(name).is_some()
        || crate::dispatch::is_shell_command(name)
    {
        return CommandKind::Builtin;
    }
    if name.contains('/') {
        let path = fshell_core::expand_tilde(name);
        return if is_executable_file(&env.cwd().join(path)) {
            CommandKind::External
        } else {
            CommandKind::Missing
        };
    }
    let path = match env.vars.read().get("PATH") {
        Some(fshell_core::Val::String(path)) => Some(path.clone()),
        _ => None,
    };
    if crate::is_external_command_at(name, path.as_deref(), &env.cwd()) {
        CommandKind::External
    } else {
        CommandKind::Missing
    }
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The shape errors of every pipeline the statements hold.
///
/// A pipeline in the line may read a name an earlier statement of the same
/// line binds, which `env` does not hold until that statement runs. Every
/// name the line binds anywhere counts as bound, so no line that would run
/// is reported.
fn shape_problems(statements: &[Stmt], env: &Env) -> Vec<Diagnostic> {
    let mut bindings = Bindings::default();
    visit::walk_stmts(&mut bindings, statements);
    let mut checker = Checker {
        env,
        bound: bindings.names,
        problems: Vec::new(),
    };
    visit::walk_stmts(&mut checker, statements);
    checker.problems
}

struct Checker<'a> {
    env: &'a Env,
    bound: FxHashSet<String>,
    problems: Vec<Diagnostic>,
}

impl Visit for Checker<'_> {
    fn visit_pipeline(&mut self, pipeline: &Pipeline) {
        if let Err(problem) = crate::shape::check_with_bindings(pipeline, self.env, &self.bound) {
            self.problems.push(problem);
        }
        visit::walk_pipeline(self, pipeline);
    }
}

/// The names statements bind.
#[derive(Default)]
struct Bindings {
    names: FxHashSet<String>,
}

impl Bindings {
    fn pattern(&mut self, pattern: &MatchPattern) {
        match pattern {
            MatchPattern::Bind(name) => {
                self.names.insert(name.clone());
            }
            MatchPattern::Map { fields, .. } => {
                for (_, field) in fields {
                    self.pattern(field);
                }
            }
            MatchPattern::Wildcard | MatchPattern::Literal(_) => {}
        }
    }
}

impl Visit for Bindings {
    fn visit_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Local { name, .. }
            | Stmt::Let { name, .. }
            | Stmt::Assign { name, .. }
            | Stmt::Update { name, .. }
            | Stmt::For { var: name, .. }
            | Stmt::ReactiveCell { name, .. }
            | Stmt::ReactiveCellEvery { name, .. } => {
                self.names.insert(name.clone());
            }
            Stmt::FnDef { params, .. } => {
                self.names
                    .extend(params.iter().map(|param| param.name.clone()));
            }
            Stmt::TryCatch {
                catch: Some(catch), ..
            } => {
                self.names.insert(catch.var.clone());
            }
            Stmt::Match { arms, .. } => {
                for arm in arms {
                    self.pattern(&arm.pattern);
                }
            }
            _ => {}
        }
        visit::walk_stmt(self, stmt);
    }
}
