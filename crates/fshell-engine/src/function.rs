// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native function calls.
//!
//! A call binds its arguments in a new local scope, runs the body there, and
//! yields the function's value and status. The body's commands write wherever
//! the caller's commands would, so a call in a pipeline stage feeds the stage
//! and a call whose value is used prints its output as a bare call does.

use crate::eval::{ExprOutcome, complete_statement, eval_expr_flow, eval_if_stmt, eval_stmt};
use crate::pipeline::{check_type_constraint, run_pipeline_statement};
use crate::{Env, Flow, FnDef};
use fshell_core::diagnostic::{Diagnostic, ErrorCode};
use fshell_core::{Expr, Pipeline, PipelineStage, Stmt, TypeConstraint, Val};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// The native function a pipeline calls, when the pipeline is exactly one
/// plain call to it. Such a call needs no stage: in value position (`let x =
/// f $a`) it yields the function's value, and as a statement it runs the body
/// in place, its output going where the statement's would.
pub(crate) fn called_function<'a>(
    pipeline: &'a Pipeline,
    env: &Env,
) -> Option<(&'a str, &'a [Expr], &'a fshell_core::span::Span, Arc<FnDef>)> {
    let [
        PipelineStage::CommandCall {
            name,
            args,
            env: inline_env,
            span,
        },
    ] = pipeline.stages.as_slice()
    else {
        return None;
    };
    // Inline variables, a POSIX function and a shadowed alias keep the
    // command path, which implements them.
    if !inline_env.is_empty()
        || env.posix_fns.read().contains_key(name)
        || env.get_alias(name).is_some()
    {
        return None;
    }
    let def = env.fns.read().get(name).cloned()?;
    Some((name, args, span, def))
}

/// How a function body ended.
pub(crate) enum CallEnd {
    /// It ran to the end or returned, with its value if it produced one.
    Value(Option<Val>),
    /// It ran `exit`, which ends the shell, not just the function.
    Exit(i32),
    /// The shell was interrupted; the caller must not continue.
    Interrupted,
}

pub(crate) struct Call {
    pub end: CallEnd,
    /// The status of the body's last command, which the call publishes.
    pub status: i64,
}

/// Calls nested deeper than this fail rather than exhaust memory.
const MAX_CALL_DEPTH: usize = 10_000;

/// Every this many nested calls, the body runs as a task of its own. A task
/// is polled from the runtime, not from inside its caller's poll, so deep
/// recursion costs heap rather than native stack.
const CALLS_PER_TASK: usize = 16;

/// Call `def` as `name` with `args`, in a new local scope of `env`.
pub(crate) fn call<'a>(
    name: &'a str,
    def: &'a Arc<FnDef>,
    args: Vec<Val>,
    env: &'a Env,
) -> Pin<Box<dyn Future<Output = Result<Call, Diagnostic>> + Send + 'a>> {
    Box::pin(async move {
        let depth = env.call_depth + 1;
        if depth > MAX_CALL_DEPTH {
            return Err(Diagnostic::engine(
                ErrorCode::InvalidArgument,
                format!("function `{name}`: calls nested more than {MAX_CALL_DEPTH} deep"),
            ));
        }
        if depth.is_multiple_of(CALLS_PER_TASK) {
            let (task_name, def, env) = (name.to_string(), Arc::clone(def), env.clone());
            return tokio::spawn(async move { run(&task_name, &def, args, &env, depth).await })
                .await
                .map_err(|error| {
                    Diagnostic::engine(
                        ErrorCode::InternalError,
                        format!("function `{name}`: {error}"),
                    )
                })?;
        }
        run(name, def, args, env, depth).await
    })
}

async fn run(
    name: &str,
    def: &FnDef,
    args: Vec<Val>,
    env: &Env,
    depth: usize,
) -> Result<Call, Diagnostic> {
    let _profile = crate::profiler::ProfilerState::guard_with(
        &env.profiler,
        crate::profiler::ProfilerCategory::FnCall,
        || format!("fn_call {name}"),
    );

    // Arity is exact: a missing argument is an error, never a silent null.
    if args.len() != def.params.len() {
        return Err(Diagnostic::engine(
            ErrorCode::TypeErrorArgCount,
            format!(
                "function `{name}` expects {} argument{}, got {}",
                def.params.len(),
                if def.params.len() == 1 { "" } else { "s" },
                args.len()
            ),
        ));
    }
    let mut frame = crate::Frame::with_capacity(def.params.len());
    for (param, arg) in def.params.iter().zip(args) {
        check_type_constraint(&arg, &param.constraint).map_err(|error| {
            in_context(error, &format!("argument `{}` of `{name}`", param.name))
        })?;
        frame.bind(&param.name, arg);
    }
    let mut fn_env = env.push_scope(frame);
    fn_env.call_depth = depth;

    let mut value = None;
    for stmt in &def.body {
        match run_body_statement(stmt, &fn_env).await? {
            Step::Next(None) => {}
            Step::Next(produced) => value = produced,
            Step::Return(returned) => {
                value = Some(returned);
                break;
            }
            Step::Exit(code) => {
                return Ok(Call {
                    end: CallEnd::Exit(code),
                    status: fn_env.exit_code(),
                });
            }
            Step::Interrupted => {
                return Ok(Call {
                    end: CallEnd::Interrupted,
                    status: fn_env.exit_code(),
                });
            }
        }
    }

    if let Some(expected) = &def.ret_type
        && let Some(v) = &value
    {
        check_type_constraint(v, &TypeConstraint::Primitive(expected.clone()))
            .map_err(|error| in_context(error, &format!("return value of `{name}`")))?;
    }
    Ok(Call {
        end: CallEnd::Value(value),
        status: fn_env.exit_code(),
    })
}

enum Step {
    /// Continue with the next statement; a value statement replaces the
    /// function's value.
    Next(Option<Val>),
    Return(Val),
    Exit(i32),
    Interrupted,
}

async fn run_body_statement(stmt: &Stmt, env: &Env) -> Result<Step, Diagnostic> {
    let flow = match stmt.unpack() {
        // An `if` in statement position also publishes its branch's status,
        // which the value path does not; `eval_if_stmt` returns both.
        Stmt::Expr(expr) if matches!(expr.unpack(), Expr::If { .. }) => {
            match eval_if_stmt(expr, env).await? {
                (Flow::Normal, v) => return Ok(Step::Next(Some(v))),
                // A false result is the branch's status, not a function error.
                (Flow::ConditionFalse, _) => return Ok(Step::Next(None)),
                (flow, _) => flow,
            }
        }
        // A pipeline runs as the top-level driver runs it, so `$?` after a
        // command in a function matches the top level.
        Stmt::Expr(expr)
            if matches!(expr.unpack(), Expr::Pipeline(_) | Expr::InlinePipeline(_)) =>
        {
            let (Expr::Pipeline(pipeline) | Expr::InlinePipeline(pipeline)) = expr.unpack() else {
                unreachable!("matched as a pipeline above")
            };
            run_pipeline_statement(pipeline, env).await?
        }
        Stmt::Expr(expr) => match eval_expr_flow(expr, env).await? {
            // A bare value publishes the same 0/1 status it does at the top
            // level (`false` is 1).
            ExprOutcome::Value(v) => {
                env.set_exit_code(if v == Val::Bool(false) { 1 } else { 0 });
                return Ok(match complete_statement(stmt, env) {
                    Flow::Exit(code) => Step::Exit(code),
                    _ => Step::Next(Some(v)),
                });
            }
            other => other.into_flow(),
        },
        _ => eval_stmt(stmt, env, false).await?,
    };
    match flow {
        Flow::Normal => match complete_statement(stmt, env) {
            Flow::Exit(code) => Ok(Step::Exit(code)),
            _ => Ok(Step::Next(None)),
        },
        Flow::ConditionFalse => Ok(Step::Next(None)),
        Flow::Return(v, _) => Ok(Step::Return(v)),
        Flow::Exit(code) => Ok(Step::Exit(code)),
        Flow::Interrupted => Ok(Step::Interrupted),
        stray @ (Flow::Break(_) | Flow::Continue(_)) => Err(stray
            .stray_diagnostic("in function")
            .expect("break and continue are stray in a function body")),
    }
}

/// Name what a type constraint error was about: `argument `b` of `add`: ...`.
/// An error from inside a function's body also points at the call that ran
/// it, so a failure deep in a helper leads back to the line that used it. The
/// chain stops after a few calls: every frame of a deep recursion says the
/// same thing.
pub(crate) fn through_call(
    diag: Diagnostic,
    name: &str,
    call: &fshell_core::span::Span,
) -> Diagnostic {
    const MAX_FRAMES: usize = 4;
    let Some(source) = call.source() else {
        return diag;
    };
    let range = fshell_core::span::SpanRange::new(call.offset(), call.len());
    let Some(first) = diag.labels().first() else {
        return diag;
    };
    if (first.source == *source && first.range == range) || diag.labels().len() > MAX_FRAMES {
        return diag;
    }
    diag.with_label(
        fshell_core::diagnostic::Label::new(Arc::clone(source), range)
            .with_text(format!("in this call to `{name}`"))
            .secondary(),
    )
}

pub(crate) fn in_context(error: Diagnostic, subject: &str) -> Diagnostic {
    if error.code() == ErrorCode::TypeConstraintError {
        let message = error.message().to_string();
        error.with_message(format!("{subject}: {message}"))
    } else {
        error
    }
}
