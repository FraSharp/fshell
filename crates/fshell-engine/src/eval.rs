// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::pipeline::check_type_constraint;
use crate::profiler::{ProfilerCategory, ProfilerState};
use crate::{
    EngineError, Env, Flow, IS_TRUSTED_CONTEXT, PipelinePayload, ReactiveEvent, collect_pipeline,
    dispatch_on_signal,
};
use fshell_core::diagnostic::Diagnostic;
use fshell_core::{
    BinOp, Expr, FxIndexMap, ParamModifier, Pipeline, PipelineStage, ProcessSubstDirection, Stmt,
    TimeUnit, Val,
};

struct ErrexitRestoreGuard<'a> {
    env: &'a Env,
    old_errexit: bool,
}

impl<'a> ErrexitRestoreGuard<'a> {
    fn new(env: &'a Env) -> Result<Self, Diagnostic> {
        let old_errexit = {
            let opts = env.options.read();
            opts.errexit
        };
        if old_errexit {
            let mut opts = env.options.write();
            opts.errexit = false;
        }
        Ok(Self { env, old_errexit })
    }
}

impl<'a> Drop for ErrexitRestoreGuard<'a> {
    fn drop(&mut self) {
        if self.old_errexit {
            self.env.options.write().errexit = true;
        }
    }
}

/// What evaluating an expression produced.
///
/// A value expression yields `Value`. An `if` used as a value can contain a
/// control transfer (`return`, `break`, `continue`, `exit`); a transfer is not
/// a value, so it propagates outward as one of the unwinding variants until a
/// statement or function boundary consumes it. Keeping it in the `Ok` channel —
/// as `Flow` does for statements — keeps it out of `Err`, so error handling
/// (`try`/`catch`, rendering, `$last_error`) can never mistake a control
/// transfer for a failure.
#[derive(Debug, Clone, PartialEq)]
pub enum ExprOutcome {
    Value(Val),
    Break(Option<fshell_core::span::Span>),
    Continue(Option<fshell_core::span::Span>),
    Return(Val, Option<fshell_core::span::Span>),
    Exit(i32),
    Interrupted,
}

impl ExprOutcome {
    /// The value, if this outcome is a value rather than a control transfer.
    pub fn value(self) -> Option<Val> {
        match self {
            ExprOutcome::Value(v) => Some(v),
            _ => None,
        }
    }

    /// The control transfer as a `Flow`; a value outcome is `Flow::Normal`.
    pub fn into_flow(self) -> Flow {
        match self {
            ExprOutcome::Value(_) => Flow::Normal,
            ExprOutcome::Break(at) => Flow::Break(at),
            ExprOutcome::Continue(at) => Flow::Continue(at),
            ExprOutcome::Return(v, at) => Flow::Return(v, at),
            ExprOutcome::Exit(c) => Flow::Exit(c),
            ExprOutcome::Interrupted => Flow::Interrupted,
        }
    }
}

/// Call a native function for its value. The body's output goes where a bare
/// call's would; the call's status is the body's last command's.
async fn call_for_value(
    name: &str,
    args: &[Expr],
    def: &Arc<crate::FnDef>,
    env: &Env,
) -> Result<ExprOutcome, Diagnostic> {
    let args = crate::pipeline::expand_command_args(args, env).await?;
    match crate::function::call(name, def, args, env).await {
        Ok(crate::function::Call {
            end: crate::function::CallEnd::Exit(code),
            ..
        }) => Ok(ExprOutcome::Exit(code)),
        Ok(crate::function::Call {
            end: crate::function::CallEnd::Interrupted,
            ..
        }) => Ok(ExprOutcome::Interrupted),
        Ok(crate::function::Call {
            end: crate::function::CallEnd::Value(value),
            status,
        }) => {
            env.record_stage_status(status);
            env.execution.record_substitution_status(status);
            Ok(ExprOutcome::Value(value.unwrap_or(Val::Null)))
        }
        Err(diag) => Err(diag),
    }
}

/// Lift a statement `Flow` into the expression evaluator's outcome. Callers only
/// reach this for unwinding flows; `Normal`/`ConditionFalse` carry no transfer.
fn flow_into_outcome(flow: Flow) -> ExprOutcome {
    match flow {
        Flow::Break(at) => ExprOutcome::Break(at),
        Flow::Continue(at) => ExprOutcome::Continue(at),
        Flow::Return(v, at) => ExprOutcome::Return(v, at),
        Flow::Exit(c) => ExprOutcome::Exit(c),
        Flow::Interrupted => ExprOutcome::Interrupted,
        Flow::Normal | Flow::ConditionFalse => ExprOutcome::Value(Val::Null),
    }
}

pub(crate) fn stmt_label(stmt: &Stmt) -> String {
    match stmt {
        Stmt::Local { name, .. } => format!("local {name}"),
        Stmt::Let { name, .. } => format!("let {name}"),
        Stmt::Assign { name, .. } => format!("assign {name}"),
        Stmt::FnDef { name, .. } => format!("fn {name}"),
        Stmt::Update { name, .. } => format!("update {name}"),
        Stmt::Source { .. } => "source ...".into(),
        Stmt::PosixBlock { .. } => "sh { ... }".into(),
        Stmt::Expr(expr) => expr_label(expr),
        Stmt::Comment(text) => {
            let trimmed = text.trim();
            if trimmed.len() > 40 {
                format!("# {:.40}...", trimmed)
            } else {
                format!("# {trimmed}")
            }
        }
        Stmt::While { .. } => "while ...".into(),
        Stmt::For { var, .. } => format!("for {var}"),
        Stmt::ReactiveCell { name, .. } => format!("cell {name}"),
        Stmt::ReactiveCellEvery { name, .. } => format!("cell {name} every"),
        Stmt::Every { .. } => "every ...".into(),
        Stmt::On { signal, .. } => format!("on {signal}"),
        Stmt::Match { .. } => "match".into(),
        Stmt::TryCatch { .. } => "try".into(),
        Stmt::WithCaps { .. } => "with caps".into(),
        Stmt::Unsafe { .. } => "unsafe".into(),
        Stmt::Return(_) => "return".into(),
        Stmt::Exit(_) => "exit".into(),
        Stmt::Break => "break".into(),
        Stmt::Continue => "continue".into(),
        Stmt::And(_, _) => "&&".into(),
        Stmt::Or(_, _) => "||".into(),
        Stmt::Background(_) => "background".into(),
        Stmt::Spanned { stmt, .. } => stmt_label(stmt),
    }
}

fn expr_label(expr: &Expr) -> String {
    let inner = match expr {
        Expr::Spanned { expr: e, .. } => e.as_ref(),
        other => other,
    };
    match inner {
        Expr::Pipeline(p) => p
            .stages
            .first()
            .map(|s| match s {
                PipelineStage::CommandCall { name, .. } => format!("{name} ..."),
                PipelineStage::Count => "count".into(),
                PipelineStage::Filter { .. } => "filter ...".into(),
                PipelineStage::Map { .. } => "map ...".into(),
                PipelineStage::Sort { .. } => "sort ...".into(),
                PipelineStage::Limit { .. } => "limit ...".into(),
                PipelineStage::BoundaryOperator { format } => format!("@{format:?}"),
                PipelineStage::Traverse { .. } => "traverse ...".into(),
                PipelineStage::Write { .. } => "write ...".into(),
                PipelineStage::Read { .. } => "read ...".into(),
                PipelineStage::Heredoc { .. } => "heredoc".into(),
                PipelineStage::HereString { .. } => "herestring".into(),
                PipelineStage::FdRedirect { .. } => "fdredirect".into(),
                PipelineStage::Hash { .. } => "hash".into(),
                PipelineStage::Mark { .. } => "mark ...".into(),
            })
            .unwrap_or_else(|| "pipeline".into()),
        Expr::Variable(name) => format!("${name}"),
        Expr::Ident(name) => name.clone(),
        Expr::BinaryOp { op, .. } => format!("binop {op:?}"),
        Expr::Not(_) => "!expr".into(),
        Expr::Neg(_) => "-expr".into(),
        Expr::MemberAccess { member, .. } => format!(".{member}"),
        Expr::If { .. } => "if".into(),
        Expr::List(_) => "list".into(),
        Expr::Map(_) => "map".into(),
        Expr::String(parts) => {
            let s: String = parts
                .iter()
                .map(|p| match p {
                    fshell_core::StringPart::Lit { text, .. } => text.as_str(),
                    fshell_core::StringPart::Expr { .. } => "{...}",
                })
                .collect();
            if s.len() > 40 {
                format!("\"{:.40}...\"", s)
            } else {
                format!("\"{s}\"")
            }
        }
        Expr::Int(n) => format!("{n}"),
        Expr::Range(range) => range.to_string(),
        Expr::Float(n) => format!("{n}"),
        Expr::Bool(b) => format!("{b}"),
        Expr::Null => "null".into(),
        Expr::VarWithModifier { name, .. } => format!("${{{name}::}}"),
        Expr::ProcessSubst { direction, .. } => match direction {
            fshell_core::ProcessSubstDirection::Input => "<(...)".into(),
            fshell_core::ProcessSubstDirection::Output => ">(...)".into(),
        },
        Expr::ArithmeticExpansion(_) => "$((...))".into(),
        Expr::AnsiCQuote(s) => {
            if s.len() > 30 {
                format!("$'{:.30}...'", s)
            } else {
                format!("$'{s}'")
            }
        }
        Expr::RawMultiLineString(_) => "'''...'''".into(),
        Expr::MultiLineString { .. } => "\"\"\"...\"\"\"".into(),
        Expr::InlinePipeline(_) => "$| ... |".into(),
        Expr::Substitution(_) => "$(...)".into(),
        Expr::Spanned { expr: e, .. } => expr_label(e),
    }
}

fn extract_setopt_args(stmt: &Stmt) -> Option<(String, Vec<String>)> {
    let inner_stmt = match stmt {
        Stmt::Spanned { stmt, .. } => stmt.as_ref(),
        other => other,
    };
    let expr = match inner_stmt {
        Stmt::Expr(e) => e,
        _ => return None,
    };
    let inner_expr = match expr {
        Expr::Spanned { expr: e, .. } => e.as_ref(),
        other => other,
    };
    let pipeline = match inner_expr {
        Expr::Pipeline(p) => p,
        _ => return None,
    };
    if pipeline.stages.len() != 1 {
        return None;
    }
    match &pipeline.stages[0] {
        PipelineStage::CommandCall { name, args, .. } => {
            if name != "setopt" && name != "unsetopt" {
                return None;
            }
            let arg_strs: Vec<String> = args
                .iter()
                .filter_map(|a| match a {
                    // A whole-literal word names an option, whatever quoting was
                    // used to write it.
                    Expr::String(parts) => fshell_core::StringPart::literal_text(parts),
                    Expr::Ident(s) => Some(s.clone()),
                    _ => None,
                })
                .collect();
            if arg_strs.is_empty() {
                return None;
            }
            Some((name.clone(), arg_strs))
        }
        _ => None,
    }
}

fn setopt_stmt(cmd_name: &str, args: Vec<String>) -> Stmt {
    let expr_args: Vec<Expr> = args.into_iter().map(Expr::Ident).collect();
    let stage = PipelineStage::CommandCall {
        name: cmd_name.to_string(),
        args: expr_args,
        env: Vec::new(),
        span: fshell_core::span::Span::detached(),
    };
    let pipeline = Pipeline::new(vec![stage]);
    Stmt::Expr(Expr::Pipeline(pipeline))
}

fn merge_adjacent_setopt(stmts: &mut Vec<Stmt>) {
    let mut result: Vec<Stmt> = Vec::with_capacity(stmts.len());
    let mut setopt_args: Vec<String> = Vec::new();
    let mut unsetopt_args: Vec<String> = Vec::new();
    let mut flushing = false;

    let drain =
        |setopt_args: &mut Vec<String>, unsetopt_args: &mut Vec<String>, result: &mut Vec<Stmt>| {
            if !setopt_args.is_empty() {
                result.push(setopt_stmt("setopt", std::mem::take(setopt_args)));
            }
            if !unsetopt_args.is_empty() {
                result.push(setopt_stmt("unsetopt", std::mem::take(unsetopt_args)));
            }
        };

    for stmt in std::mem::take(stmts) {
        if let Some((cmd, args)) = extract_setopt_args(&stmt) {
            if cmd == "setopt" {
                setopt_args.extend(args);
            } else {
                unsetopt_args.extend(args);
            }
            flushing = true;
        } else {
            if flushing {
                drain(&mut setopt_args, &mut unsetopt_args, &mut result);
                flushing = false;
            }
            result.push(stmt);
        }
    }
    if flushing {
        drain(&mut setopt_args, &mut unsetopt_args, &mut result);
    }
    *stmts = result;
}

async fn try_run_startup_builtin(
    pipeline: &Pipeline,
    env: &Env,
) -> Option<Result<Flow, Diagnostic>> {
    if !env
        .is_loading_init_script
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return None;
    }
    // This builtin is the whole statement, so it owns the statement's outcome.
    let outcomes = crate::execution::PipelineOutcomes::new();
    outcomes.set_stages(1);
    let mut builtin_env = env.clone();
    builtin_env.attach_stage(outcomes.clone(), crate::execution::Slot::Stage(0));

    let stage = pipeline.stages.first()?;
    let PipelineStage::CommandCall {
        name,
        args: raw_args,
        env: inline_env,
        span: _,
    } = stage
    else {
        return None;
    };

    if !inline_env.is_empty() {
        return None;
    }

    let handler = env.get_builtin(name)?;

    let mut evaluated_args = Vec::with_capacity(raw_args.len());
    for arg in raw_args {
        evaluated_args.push(eval_expr(arg, env).await.ok()?);
    }
    let evaluated_args = env.builtin_arguments(name, evaluated_args);

    let (out_tx, _out_rx) = crate::pipe_channel(1);

    match handler(None, evaluated_args, &builtin_env, out_tx, None) {
        Ok(()) => {
            // The statement is complete: publish what the builtin recorded.
            let last_ec = crate::pipeline_finalize(&outcomes, Vec::new(), false).exit_code;
            env.set_exit_code(last_ec);
            let errexit = Some(env.options.read())?.errexit;
            if errexit && last_ec != 0 {
                return Some(Ok(Flow::Exit(last_ec as i32)));
            }
            Some(Ok(Flow::Normal))
        }
        Err(e) => {
            let msg = e.to_string();
            env.set_exit_code(1);
            Some(Err(EngineError::PipelineError {
                message: msg,
                span: None,
            }
            .into()))
        }
    }
}

use fshell_hash::FxHashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc::Receiver;
use tokio::sync::watch;
use ustr::ustr;

/// The operand types of a binary operation, for a type mismatch message.
/// An arithmetic operator applied to operands it does not combine, worded the
/// way the operation reads: "cannot add `String` to `List`".
fn operand_error(op: BinOp, (lhs, rhs): &(Val, Val)) -> Diagnostic {
    let (l, r) = (lhs.type_name(), rhs.type_name());
    let message = match op {
        BinOp::Add => format!("cannot add `{r}` to `{l}`"),
        BinOp::Sub => format!("cannot subtract `{r}` from `{l}`"),
        BinOp::Mul => format!("cannot multiply `{l}` by `{r}`"),
        _ => format!("cannot divide `{l}` by `{r}`"),
    };
    let help = match (op, lhs, rhs) {
        (BinOp::Add, Val::List(_), _) => {
            Some("to append one item, add a list holding it: `$list + [item]`")
        }
        (BinOp::Add, Val::String(_), _) | (BinOp::Add, _, Val::String(_)) => {
            Some("to join text, interpolate both values: `\"{a}{b}\"`")
        }
        _ => None,
    };
    let diag = Diagnostic::engine(fshell_core::diagnostic::Code::TypeError, message);
    match help {
        Some(help) => diag.with_help(help),
        None => diag,
    }
}

pub(crate) fn val_to_bool(val: &Val) -> Result<bool, Diagnostic> {
    match val {
        Val::Bool(b) => Ok(*b),
        Val::List(list) if list.len() == 1 => val_to_bool(&list[0]),
        other => Err(EngineError::TypeMismatch {
            expected: "Bool".to_string(),
            found: other.type_name().to_string(),
            span: None,
        }
        .into()),
    }
}

macro_rules! eval_sync_val {
    ($expr:expr, $env:expr) => {
        match try_eval_sync($expr, $env)? {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        }
    };
}

macro_rules! eval_async_val {
    ($expr:expr, $env:expr) => {
        eval_expr($expr, $env).await?
    };
}

/// Evaluate a sub-expression inside the flow-aware evaluator (`eval_expr_flow`),
/// propagating a control transfer outward instead of mistaking it for a value.
macro_rules! eval_async_flow {
    ($expr:expr, $env:expr) => {
        match eval_expr_flow($expr, $env).await? {
            ExprOutcome::Value(v) => v,
            other => return Ok(other),
        }
    };
}

/// Evaluate a statement's right-hand side, unwinding when the expression
/// transfers control — `let x = if c { return 1 } else { 2 }` must return, not
/// bind `x`.
macro_rules! eval_rhs {
    ($expr:expr, $env:expr) => {
        match eval_expr_flow($expr, $env).await? {
            ExprOutcome::Value(v) => v,
            other => return Ok(other.into_flow()),
        }
    };
}

/// Interpolate a word, keeping each fragment's quoting.
///
/// This is the single implementation of word interpolation: the plain string
/// value below is derived from it, so a word's text and its provenance cannot
/// disagree.
macro_rules! interp_word {
    ($parts:expr, $env:expr, $eval:tt) => {{
        let mut word = $crate::word::ExpandedWord::default();
        for part in $parts {
            match part {
                fshell_core::StringPart::Lit { text, quote } => word.push(text.clone(), *quote),
                // An interpolated value is data however the word was quoted:
                // native words never glob or brace-expand a value.
                fshell_core::StringPart::Expr { expr, .. } => {
                    let val = $eval!(expr, $env);
                    let text = match val {
                        Val::String(s) => s,
                        // A command substitution's output is bytes, not an fsh
                        // value: it contributes newline-separated text with its
                        // trailing newlines stripped, the way POSIX strips `$(...)`.
                        other
                            if matches!(
                                expr.unpack(),
                                Expr::Pipeline(_) | Expr::InlinePipeline(_) | Expr::Substitution(_)
                            ) =>
                        {
                            substitution_text(&other)
                        }
                        other => other.to_text(),
                    };
                    word.push(text, fshell_core::QuoteKind::Double);
                }
            }
        }
        word
    }};
}

macro_rules! interp_string {
    ($parts:expr, $env:expr, $eval:tt) => {
        interp_word!($parts, $env, $eval).text()
    };
}

/// Evaluate a word to its value *and* its source quoting.
///
/// The pipeline uses this for command arguments so that globbing and brace
/// expansion can tell a quoted `*` from an active one — which the `Val` alone
/// cannot say, since quoting is a property of the word rather than the value.
pub async fn eval_word(
    parts: &[fshell_core::StringPart],
    env: &Env,
) -> Result<crate::word::ExpandedWord, Diagnostic> {
    Ok(interp_word!(parts, env, eval_async_val))
}

macro_rules! build_list {
    ($exprs:expr, $env:expr, $eval:tt) => {{
        let mut vals = Vec::new();
        for e in $exprs {
            vals.push($eval!(e, $env));
        }
        vals
    }};
}

macro_rules! build_map {
    ($pairs:expr, $env:expr, $eval:tt) => {{
        let mut map = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        for (k, v) in $pairs {
            map.insert(ustr(k), $eval!(v, $env));
        }
        map
    }};
}

/// What a `for` loop walks: the values of a list, or the numbers of a range
/// produced one at a time.
enum LoopItems {
    Values(std::vec::IntoIter<Val>),
    Range(fshell_core::range::IntRangeIter),
}

impl Iterator for LoopItems {
    type Item = Val;

    fn next(&mut self) -> Option<Val> {
        match self {
            LoopItems::Values(values) => values.next(),
            LoopItems::Range(numbers) => numbers.next().map(Val::Int),
        }
    }
}

/// Strip the `Spanned` wrappers around `expr`. The innermost span is the one
/// an error from the expression reports.
fn strip_expr_spans(mut expr: &Expr) -> (&Expr, Option<fshell_core::span::Span>) {
    let mut innermost = None;
    while let Expr::Spanned { expr: inner, span } = expr {
        innermost = Some(span.clone());
        expr = inner;
    }
    (expr, innermost)
}

/// [`strip_expr_spans`] for statements.
fn strip_stmt_spans(mut stmt: &Stmt) -> (&Stmt, Option<fshell_core::span::Span>) {
    let mut innermost = None;
    while let Stmt::Spanned { stmt: inner, span } = stmt {
        innermost = Some(span.clone());
        stmt = inner;
    }
    (stmt, innermost)
}

pub(crate) fn with_diagnostic_span(
    diag: Diagnostic,
    span: Option<fshell_core::span::Span>,
) -> Diagnostic {
    if let Some(span) = span
        && diag.labels().is_empty()
        && let Some(source) = span.source()
    {
        return diag.with_label(fshell_core::diagnostic::Label::new(
            std::sync::Arc::clone(source),
            fshell_core::span::SpanRange::new(span.offset(), span.len()),
        ));
    }
    diag
}

pub(crate) fn try_eval_sync(expr: &Expr, env: &Env) -> Option<Result<Val, Diagnostic>> {
    let (cur, span) = strip_expr_spans(expr);
    let res = fshell_core::stack::guarded(|| try_eval_sync_inner(cur, env));
    res.map(|r| r.map_err(|err| with_diagnostic_span(err, span)))
}

fn try_eval_sync_inner(expr: &Expr, env: &Env) -> Option<Result<Val, Diagnostic>> {
    match expr {
        Expr::Null => Some(Ok(Val::Null)),
        Expr::Bool(b) => Some(Ok(Val::Bool(*b))),
        Expr::Int(i) => Some(Ok(Val::Int(*i))),
        Expr::Float(f) => Some(Ok(Val::Float(*f))),
        Expr::Ident(name) => Some(Ok(resolve_ident_value(name, env))),
        Expr::String(parts) => {
            let res = interp_string!(parts, env, eval_sync_val);
            Some(Ok(Val::String(res)))
        }
        Expr::List(exprs) => {
            let mut vals = Vec::new();
            for e in exprs {
                vals.push(eval_sync_val!(e, env));
            }
            Some(Ok(Val::List(vals)))
        }
        Expr::Map(pairs) => {
            let mut map = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            for (k, v) in pairs {
                map.insert(ustr(k), eval_sync_val!(v, env));
            }
            Some(Ok(Val::Map(map)))
        }
        Expr::Variable(name) => {
            if env.reactive.has_cells.load(Ordering::Relaxed)
                && env.reactive.cells.read().contains_key(name)
            {
                return None;
            }
            if let Some(ref locals) = env.local_vars
                && let Some(val) = locals.get(name)
            {
                return Some(Ok(val));
            }
            Some(lookup_variable_fallback(name, env))
        }
        Expr::BinaryOp { op, lhs, rhs, span } => {
            let at = |error| with_diagnostic_span(error, Some(span.clone()));
            if *op == BinOp::And || *op == BinOp::Or {
                let l = eval_sync_val!(lhs, env);
                let b = match val_to_bool(&l) {
                    Ok(b) => b,
                    Err(e) => return Some(Err(at(e))),
                };
                if *op == BinOp::And && !b {
                    return Some(Ok(Val::Bool(false)));
                }
                if *op == BinOp::Or && b {
                    return Some(Ok(Val::Bool(true)));
                }
                let r = eval_sync_val!(rhs, env);
                return Some(eval_binop(*op, l, r).map_err(at));
            }
            let l = eval_sync_val!(lhs, env);
            let r = eval_sync_val!(rhs, env);
            Some(eval_binop(*op, l, r).map_err(at))
        }
        Expr::Neg(inner) => {
            let v = eval_sync_val!(inner, env);
            Some(negate(v))
        }
        Expr::Not(inner) => {
            let old_errexit = env.options.read().errexit;
            if old_errexit {
                return None;
            }
            let v = eval_sync_val!(inner, env);
            let b = match val_to_bool(&v) {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Val::Bool(!b)))
        }
        Expr::MemberAccess { expr, member } => {
            let val = eval_sync_val!(expr, env);
            Some(member_access_dispatch(val, member))
        }
        // An unset-tolerant modifier needs the "not defined" outcome, which
        // the async path observes.
        Expr::VarWithModifier { modifier, .. } if modifier.tolerates_unset() => None,
        Expr::VarWithModifier { name, modifier } => {
            let val = eval_sync_val!(&Expr::Variable(name.clone()), env);
            try_apply_modifier_sync(name, val, modifier, env)
        }
        Expr::AnsiCQuote(s) => Some(Ok(Val::String(parse_ansi_c_quote(s)))),
        Expr::RawMultiLineString(s) => Some(Ok(Val::String(s.clone()))),
        Expr::MultiLineString { parts } => {
            let res = interp_string!(parts, env, eval_sync_val);
            Some(Ok(Val::String(res)))
        }
        _ => None,
    }
}

/// Apply a parameter expansion modifier (sync version for try_eval_sync).
fn apply_pure_modifier(s: &str, modifier: &ParamModifier) -> Option<Result<Val, Diagnostic>> {
    let result = match modifier {
        ParamModifier::Tail => std::path::Path::new(s)
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default(),
        ParamModifier::Head => std::path::Path::new(s)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".to_string()),
        ParamModifier::Root => std::path::Path::new(s)
            .with_extension("")
            .to_string_lossy()
            .to_string(),
        ParamModifier::Ext => std::path::Path::new(s)
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default(),
        ParamModifier::Upper => s.to_uppercase(),
        ParamModifier::Lower => s.to_lowercase(),
        ParamModifier::StringLength => {
            return Some(Ok(Val::Int(s.chars().count() as i64)));
        }
        ParamModifier::Substring { offset, length } => {
            let chars: Vec<char> = s.chars().collect();
            let start = if *offset < 0 {
                (chars.len() as i64 + offset).max(0) as usize
            } else {
                (*offset).max(0) as usize
            };
            let start = start.min(chars.len());
            match length {
                Some(len) => {
                    // `start + len` can overflow for an absurd length (e.g.
                    // u64::MAX); saturate before clamping so the slice range
                    // stays valid instead of panicking.
                    let end = start.saturating_add(*len as usize).min(chars.len());
                    chars[start..end].iter().collect()
                }
                None => chars[start..].iter().collect(),
            }
        }
        _ => return None,
    };
    Some(Ok(Val::String(result)))
}

macro_rules! eval_sync {
    ($expr:expr, $env:expr) => {
        match try_eval_sync($expr, $env)? {
            Ok(v) => v.to_text(),
            Err(e) => return Some(Err(e)),
        }
    };
}

macro_rules! eval_async {
    ($expr:expr, $env:expr) => {
        eval_expr($expr, $env).await?.to_text()
    };
}

macro_rules! bail_sync {
    ($msg:expr) => {
        return Some(Err(EngineError::from($msg).into()))
    };
}

macro_rules! bail_async {
    ($msg:expr) => {
        return Err(EngineError::from($msg).into())
    };
}

/// A `${x#pattern}` operand as a shell pattern: quoted, escaped and
/// interpolated text matches itself, unquoted wildcards are live.
macro_rules! pattern_word {
    ($expr:expr, $env:expr, $eval_val:tt, $eval:tt) => {
        match $expr.unpack() {
            Expr::String(parts) => interp_word!(parts, $env, $eval_val).glob_pattern(),
            other => fshell_core::shell_glob::escape(&$eval!(other, $env)),
        }
    };
}

macro_rules! modifier_arms {
    ($s:ident, $val:ident, $modifier:ident, $name:ident, $env:ident, $eval:tt, $eval_val:tt, $bail:tt) => {
        match $modifier {
            ParamModifier::Default(default_expr) => {
                if $s.is_empty() || matches!($val, Val::Null) {
                    $eval!(default_expr, $env)
                } else {
                    $s
                }
            }
            ParamModifier::AssignDefault(default_expr) => {
                if $s.is_empty() || matches!($val, Val::Null) {
                    let text = $eval!(default_expr, $env);
                    {
                        let mut vars = $env.vars.write();
                        vars.insert($name.to_string(), Val::String(text.clone()));
                    }
                    text
                } else {
                    $s
                }
            }
            ParamModifier::ErrorIfUnset(msg_expr) => {
                if $s.is_empty() || matches!($val, Val::Null) {
                    let msg = $eval!(msg_expr, $env);
                    $bail!(format!("${{{}}}: {}", $name, msg));
                }
                $s
            }
            ParamModifier::Alternate(alt_expr) => {
                if !$s.is_empty() && !matches!($val, Val::Null) {
                    $eval!(alt_expr, $env)
                } else {
                    String::new()
                }
            }
            ParamModifier::ShortestPrefix(pattern)
            | ParamModifier::LongestPrefix(pattern)
            | ParamModifier::ShortestSuffix(pattern)
            | ParamModifier::LongestSuffix(pattern) => {
                use fshell_core::shell_glob::{End, remove_match};
                let pattern = pattern_word!(pattern, $env, $eval_val, $eval);
                let (end, longest) = match $modifier {
                    ParamModifier::ShortestPrefix(_) => (End::Start, false),
                    ParamModifier::LongestPrefix(_) => (End::Start, true),
                    ParamModifier::ShortestSuffix(_) => (End::End, false),
                    _ => (End::End, true),
                };
                remove_match(&$s, &pattern, end, longest)
            }
            ParamModifier::Replace {
                pattern,
                replacement,
                global,
            } => {
                use fshell_core::shell_glob::{Replace, replace_matches};
                let pattern = pattern_word!(pattern, $env, $eval_val, $eval);
                let replacement = $eval!(replacement, $env);
                let mode = if *global {
                    Replace::All
                } else {
                    Replace::First
                };
                replace_matches(&$s, &pattern, &replacement, mode)
            }
            _ => unreachable!("pure modifier should have been handled"),
        }
    };
}

fn try_apply_modifier_sync(
    name: &str,
    val: Val,
    modifier: &ParamModifier,
    env: &Env,
) -> Option<Result<Val, Diagnostic>> {
    let s = val.to_text();
    if let Some(pure) = apply_pure_modifier(&s, modifier) {
        return Some(pure);
    }
    let result = modifier_arms!(
        s,
        val,
        modifier,
        name,
        env,
        eval_sync,
        eval_sync_val,
        bail_sync
    );
    Some(Ok(Val::String(result)))
}

/// Apply a parameter expansion modifier (async version for eval_expr).
async fn apply_modifier_async(
    name: &str,
    val: Val,
    modifier: &ParamModifier,
    env: &Env,
) -> Result<Val, Diagnostic> {
    let s = val.to_text();
    if let Some(pure) = apply_pure_modifier(&s, modifier) {
        return pure;
    }
    let result = modifier_arms!(
        s,
        val,
        modifier,
        name,
        env,
        eval_async,
        eval_async_val,
        bail_async
    );
    Ok(Val::String(result))
}

/// `-x`: a number's negation, refusing the one integer with no negation.
pub(crate) fn negate(value: Val) -> Result<Val, Diagnostic> {
    match value {
        Val::Int(number) => number.checked_neg().map(Val::Int).ok_or_else(|| {
            EngineError::NumericOverflow {
                message: format!("cannot negate {number}: integer overflow"),
                span: None,
            }
            .into()
        }),
        Val::Float(number) => Ok(Val::Float(-number)),
        other => Err(EngineError::TypeMismatch {
            expected: "Int or Float".to_string(),
            found: other.type_name().to_string(),
            span: None,
        }
        .into()),
    }
}

/// One tick of an `every` cell: the values its body's expressions produce.
async fn every_tick(body: &[Stmt], env: &Env) -> Result<Vec<Val>, Diagnostic> {
    let mut results = Vec::new();
    for stmt in body {
        match stmt.unpack() {
            Stmt::Expr(expr) => match eval_expr(expr, env).await? {
                Val::List(list) => results.extend(list),
                Val::Null => {}
                other => results.push(other),
            },
            _ => {
                Box::pin(eval_stmt(stmt, env, false)).await?;
            }
        }
    }
    Ok(results)
}

/// `env`, `options`, `last_error` and `err` are the shell's own: a value
/// bound to one would never be seen, or would hide what the shell reports.
fn check_assignable(name: &str) -> Result<(), Diagnostic> {
    match crate::reserved_variable(name) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

pub(crate) fn resolve_ident_value(name: &str, env: &Env) -> Val {
    if let Some(ref locals) = env.local_vars
        && let Some(val) = locals.get(name)
    {
        return val;
    }
    let vars = env.vars.read();
    if let Some(val) = vars.get(name) {
        return val.clone();
    }
    if let Some(Val::Map(env_map)) = vars.get("env")
        && let Some(val) = env_map.get(&ustr(name))
    {
        return val.clone();
    }
    Val::String(name.to_string())
}

fn lookup_variable_fallback(name: &str, env: &Env) -> Result<Val, Diagnostic> {
    if name == "?" || name == "status" {
        return Ok(Val::Int(env.exit_code()));
    }
    if name == "$" {
        // `$$` — the shell's own process id, inherited by subshell processes.
        return Ok(Val::Int(crate::background::shell_pid() as i64));
    }
    if name == "!" {
        // `$!` — pid of the most recent background job; empty, as in any
        // shell, before there has been one.
        let pid = env.last_bg_pid.load(Ordering::Relaxed);
        return Ok(if pid > 0 {
            Val::Int(pid as i64)
        } else {
            Val::String(String::new())
        });
    }
    if name == "env" {
        env.ensure_env_populated();
    }
    if name == "options" {
        return Ok(env.options_record());
    }
    if let Some(val) = env.special_vars.resolve(name) {
        return Ok(val);
    }
    let vars = env.vars.read();
    if let Some(val) = vars.get(name) {
        return Ok(val.clone());
    }
    if let Some(Val::Map(env_map)) = vars.get("env")
        && let Some(val) = env_map.get(&ustr(name))
    {
        return Ok(val.clone());
    }
    let nounset = env.options.read().nounset;
    if nounset {
        Err(EngineError::VariableNotFound {
            name: name.to_string(),
            span: None,
        }
        .into())
    } else {
        Ok(Val::Null)
    }
}

/// `name op= val`: update the innermost binding of `name`, or start an unset
/// one from `""` for a string append and `0` otherwise, as bash does.
fn update_variable(env: &Env, name: &str, op: BinOp, val: Val) -> Result<(), Diagnostic> {
    let mut val = Some(val);
    if let Some(locals) = &env.local_vars
        && let Some(result) = locals.with_binding_mut(name, |slot| {
            update_in_place(slot, op, val.take().expect("the update applies once"))
        })
    {
        return result;
    }
    let val = val.expect("no local binding took the value");
    let mut vars = env.vars.write();
    if let Some(slot) = vars.get_mut(name) {
        return update_in_place(slot, op, val);
    }
    let base = match (&val, op) {
        (Val::String(_), BinOp::Add) => Val::String(String::new()),
        _ => Val::Int(0),
    };
    vars.insert(name.to_string(), eval_binop(op, base, val)?);
    drop(vars);
    warn_auto_declare(env, name);
    Ok(())
}

/// Apply `slot op= val`. Appending to a string or a list extends it where it
/// is, so building one in a loop is linear rather than a copy per step; the
/// other operators work on scalars, which copy cheaply.
fn update_in_place(slot: &mut Val, op: BinOp, val: Val) -> Result<(), Diagnostic> {
    match (op, &mut *slot, val) {
        (BinOp::Add, Val::String(s), Val::String(t)) => s.push_str(&t),
        (BinOp::Add, Val::List(items), Val::List(more)) => items.extend(more),
        (op, current, val) => *current = eval_binop(op, current.clone(), val)?,
    }
    Ok(())
}

/// One-time nudge, in an interactive session, the first time a bare
/// assignment auto-declares a variable. A script or `-c` command is not the
/// place for style advice: its stderr is its caller's.
fn warn_auto_declare(env: &Env, name: &str) {
    if !env.options.read().interactive || env.auto_declare_warned.swap(true, Ordering::Relaxed) {
        return;
    }
    env.render_diagnostic(
        &Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::LintImplicitDeclaration,
            format!("`{name}=...` declared `{name}`"),
        )
        .with_help(format!(
            "bare assignment is kept for bash compatibility; prefer `let {name} = ...` for new variables"
        )),
    );
}

/// A map or record asked for a field it does not carry: name the nearest field
/// it does, and list them when there are few enough to read.
fn no_such_field<'a>(member: &str, fields: impl Iterator<Item = &'a str> + Clone) -> Diagnostic {
    let mut diag = Diagnostic::engine(
        fshell_core::diagnostic::Code::NoSuchField,
        format!("this map has no field `{member}`"),
    );
    if let Some(nearest) = crate::suggestions::closest(member, fields.clone()) {
        diag = diag.with_suggestion(format!("`{nearest}`"));
    }
    let listed: Vec<String> = fields.take(9).map(|field| format!("`{field}`")).collect();
    match listed.len() {
        0 => diag.with_note("the map is empty"),
        1..=8 => diag.with_note(format!("the map has {}", listed.join(", "))),
        _ => diag,
    }
}

pub(crate) fn member_access_dispatch(val: Val, member: &str) -> Result<Val, Diagnostic> {
    let mut base = val;
    // A captured single-record pipeline yields a one-element list holding a map;
    // unwrap only that case (not e.g. `[42].x`).
    if let Val::List(ref mut list) = base
        && list.len() == 1
        && matches!(list.first(), Some(Val::Map(_)))
        && let Some(v) = list.pop()
    {
        base = v;
    }
    match base {
        Val::Map(map) => map
            .get(&ustr(member))
            .cloned()
            .ok_or_else(|| no_such_field(member, map.keys().map(|key| key.as_str()))),
        Val::ObjectGraph { root, graph } => {
            if let Some(node_data) = graph.nodes.get(&root) {
                if let Some(prop_val) = node_data.properties.get(&ustr(member)) {
                    return Ok(prop_val.clone());
                }
                if let Some(edges) = graph.edges.get(&root)
                    && let Some(edge) = edges.iter().find(|e| e.label == ustr(member))
                {
                    return Ok(Val::ObjectGraph {
                        root: edge.target,
                        graph: graph.clone(),
                    });
                }
                Err(Diagnostic::engine(
                    fshell_core::diagnostic::Code::NoSuchField,
                    format!("node {root} has no property or edge `{member}`"),
                ))
            } else {
                Err(EngineError::from(format!("Invalid root node ID: {root}")).into())
            }
        }
        Val::String(s) if s == "process" && member == "spawn" => {
            Ok(Val::Capability(fshell_core::ResourceHandle::ProcessSpawn))
        }
        Val::String(s) if s == "net" && member == "all" => {
            Ok(Val::Capability(fshell_core::ResourceHandle::NetworkAll))
        }
        other => Err(Diagnostic::engine(
            fshell_core::diagnostic::Code::NoSuchField,
            format!("`{}` has no field `{member}`", other.type_name()),
        )
        .with_note("only maps, records and graph nodes have fields")),
    }
}

/// Evaluate an `if` in statement position, returning both the control flow its
/// body produced and the value of the taken branch.
///
/// `eval_expr_flow` already lets a transfer out of an `if` used as a value; this
/// is the statement shape, which additionally reports each body statement's
/// status and captures the branch's value so `if` can be a function's last
/// expression.
// `async_recursion` marks the boxed-future function `#[must_use]`, and the
// returned future already is; the duplicate is generated, not written here.
#[allow(clippy::double_must_use)]
pub(crate) async fn eval_if_stmt(expr: &Expr, env: &Env) -> Result<(Flow, Val), Diagnostic> {
    let Expr::If {
        condition,
        then_body,
        else_body,
    } = expr.unpack()
    else {
        return Ok(match eval_expr_flow(expr, env).await? {
            ExprOutcome::Value(v) => (Flow::Normal, v),
            other => (other.into_flow(), Val::Null),
        });
    };

    let old_errexit = env.options.read().errexit;
    if old_errexit {
        env.options.write().errexit = false;
    }
    let cond_res = eval_expr_flow(condition, env).await;
    if old_errexit {
        env.options.write().errexit = true;
    }
    let is_truthy = match cond_res? {
        ExprOutcome::Value(v) => val_to_bool(&v)?,
        other => return Ok((other.into_flow(), Val::Null)),
    };

    let body = if is_truthy {
        then_body
    } else if let Some(else_body) = else_body {
        else_body
    } else {
        // No branch ran, so the `if` completed successfully.
        env.set_exit_code(0);
        return Ok((Flow::Normal, Val::Null));
    };

    let mut result = Val::Null;
    for stmt in body {
        let flow = match stmt.unpack() {
            // Nested `if` in statement position: recurse so its flow propagates.
            // The recursive future is boxed so this one has a finite size.
            Stmt::Expr(e) if matches!(e.unpack(), Expr::If { .. }) => {
                let (flow, val) = Box::pin(eval_if_stmt(e, env)).await?;
                result = val;
                flow
            }
            // A simple expression yields the body's value, so an `if` can still be
            // a function's last expression. A *pipeline* in statement position is
            // not an expression to capture: it runs as a statement, which is what
            // publishes its status.
            Stmt::Expr(e) if !matches!(e.unpack(), Expr::Pipeline(_) | Expr::InlinePipeline(_)) => {
                match eval_expr_flow(e, env).await? {
                    // A bare value publishes 0, or 1 for `false`, as it does
                    // at the top level.
                    ExprOutcome::Value(v) => {
                        env.set_exit_code(i64::from(v == Val::Bool(false)));
                        result = v;
                        Flow::Normal
                    }
                    other => return Ok((other.into_flow(), result)),
                }
            }
            _ => eval_stmt(stmt, env, false).await?,
        };
        if !flow.is_normal() {
            return Ok((flow, result));
        }
        if let exit @ Flow::Exit(_) = complete_statement(stmt, env) {
            return Ok((exit, result));
        }
    }
    Ok((Flow::Normal, result))
}

/// Evaluate an expression to a value.
///
/// This is the value-context entry point: a control transfer has no destination
/// here, so `exit` records its request for the statement driver, and any other
/// transfer is reported rather than silently dropped. Statement and function
/// evaluators use `eval_expr_flow` so a transfer can unwind instead.
pub fn eval_expr<'a>(
    expr: &'a Expr,
    env: &'a Env,
) -> Pin<Box<dyn Future<Output = Result<Val, Diagnostic>> + Send + 'a>> {
    Box::pin(async move {
        match eval_expr_flow(expr, env).await? {
            ExprOutcome::Value(v) => Ok(v),
            ExprOutcome::Exit(code) => {
                *env.job_control.exit_request.lock() =
                    Some(crate::job_control::ExitRequest::Code(code));
                Ok(Val::Null)
            }
            ExprOutcome::Interrupted => {
                *env.job_control.exit_request.lock() =
                    Some(crate::job_control::ExitRequest::Code(130));
                Ok(Val::Null)
            }
            ExprOutcome::Return(..) | ExprOutcome::Break(_) | ExprOutcome::Continue(_) => {
                Err(EngineError::Generic {
                    message: "control flow transfer used where a value was expected".to_string(),
                    span: None,
                }
                .into())
            }
        }
    })
}

/// Evaluate an expression to its outcome, carrying any control transfer in the
/// `Ok` channel so it can unwind through nested value expressions.
pub fn eval_expr_flow<'a>(
    expr: &'a Expr,
    env: &'a Env,
) -> Pin<Box<dyn Future<Output = Result<ExprOutcome, Diagnostic>> + Send + 'a>> {
    if let Some(res) = try_eval_sync(expr, env) {
        return Box::pin(async move { res.map(ExprOutcome::Value) });
    }
    // Iterative handling for deeply nested Spanned wrappers (e.g. (((42))) ) to avoid stack overflow.
    let (cur, span) = strip_expr_spans(expr);
    if span.is_some() {
        return Box::pin(async move {
            let res = eval_expr_flow(cur, env).await;
            res.map_err(|err| with_diagnostic_span(err, span))
        });
    }
    Box::pin(async move {
        match cur {
            Expr::Spanned { .. } => unreachable!("Spanned should have been stripped"),
            Expr::Null => Ok(ExprOutcome::Value(Val::Null)),
            Expr::Bool(b) => Ok(ExprOutcome::Value(Val::Bool(*b))),
            Expr::Int(i) => Ok(ExprOutcome::Value(Val::Int(*i))),
            Expr::Range(range) => Ok(ExprOutcome::Value(Val::List(
                range.iter().map(Val::Int).collect(),
            ))),
            Expr::Float(f) => Ok(ExprOutcome::Value(Val::Float(*f))),
            Expr::Ident(name) => Ok(ExprOutcome::Value(resolve_ident_value(name, env))),
            Expr::String(parts) => {
                let res = interp_string!(parts, env, eval_async_flow);
                Ok(ExprOutcome::Value(Val::String(res)))
            }
            Expr::List(exprs) => {
                let vals = build_list!(exprs, env, eval_async_flow);
                Ok(ExprOutcome::Value(Val::List(vals)))
            }
            Expr::Map(pairs) => {
                let map = build_map!(pairs, env, eval_async_flow);
                Ok(ExprOutcome::Value(Val::Map(map)))
            }
            Expr::Variable(name) => {
                if let Some(ref locals) = env.local_vars
                    && let Some(val) = locals.get(name)
                {
                    return Ok(ExprOutcome::Value(val));
                }
                let mut found_cell = None;
                if env
                    .reactive
                    .has_cells
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    let cells = lock_reactive!(env.reactive.cells.read());
                    if let Some(rx) = cells.get(name) {
                        env.track_cell(name.clone());
                        found_cell = Some(Val::List((**rx.borrow()).clone()));
                    }
                }
                if let Some(val) = found_cell {
                    Ok(ExprOutcome::Value(val))
                } else {
                    lookup_variable_fallback(name, env).map(ExprOutcome::Value)
                }
            }
            Expr::Neg(inner) => {
                let v = eval_async_flow!(inner, env);
                negate(v).map(ExprOutcome::Value)
            }
            // Unary boolean negation `!expr`
            Expr::Not(inner) => {
                let _guard = ErrexitRestoreGuard::new(env)?;
                let v = eval_async_flow!(inner, env);
                let b = val_to_bool(&v)?;
                Ok(ExprOutcome::Value(Val::Bool(!b)))
            }
            Expr::BinaryOp { op, lhs, rhs, span } => {
                let at = |error| with_diagnostic_span(error, Some(span.clone()));
                if *op == BinOp::And || *op == BinOp::Or {
                    let l = eval_async_flow!(lhs, env);
                    let b = val_to_bool(&l).map_err(at)?;
                    if *op == BinOp::And && !b {
                        return Ok(ExprOutcome::Value(Val::Bool(false)));
                    }
                    if *op == BinOp::Or && b {
                        return Ok(ExprOutcome::Value(Val::Bool(true)));
                    }
                    let r = eval_async_flow!(rhs, env);
                    return eval_binop(*op, l, r).map(ExprOutcome::Value).map_err(at);
                }
                let l = eval_async_flow!(lhs, env);
                let r = eval_async_flow!(rhs, env);
                eval_binop(*op, l, r).map(ExprOutcome::Value).map_err(at)
            }
            Expr::MemberAccess { expr, member } => {
                let val = eval_async_flow!(expr, env);
                member_access_dispatch(val, member).map(ExprOutcome::Value)
            }
            Expr::Pipeline(pipeline) => {
                if let Some((name, args, _, def)) = crate::function::called_function(pipeline, env)
                {
                    return call_for_value(name, args, &def, env).await;
                }
                let results = collect_pipeline(pipeline, env).await?;
                Ok(ExprOutcome::Value(Val::List(results)))
            }
            Expr::InlinePipeline(pipeline) => {
                let results = collect_pipeline(pipeline, env).await?;
                Ok(ExprOutcome::Value(Val::List(results)))
            }
            Expr::Substitution(stmts) => {
                // Run the body against a captured child environment: pipeline
                // output is collected rather than written to stdout, and the
                // collected values are the substitution's value.
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let mut sub_env = env.clone();
                sub_env.is_captured = true;
                sub_env.output = Some(tx);
                let mut results = Captured::default();
                // `$?` stays what it was while the rest of the word expands;
                // the substitution's own status is recorded for an assignment.
                let status_before = env.exit_code();
                let mut hard: Option<Diagnostic> = None;
                for stmt in stmts {
                    match stmt.unpack() {
                        // A bare value expression — a literal such as `true`, an
                        // arithmetic expression, an `if` used as a value — is the
                        // substitution's value directly; a command writes to the
                        // sink and is collected by the drain below.
                        Stmt::Expr(e)
                            if !matches!(
                                e.unpack(),
                                Expr::Pipeline(_) | Expr::InlinePipeline(_)
                            ) =>
                        {
                            match eval_expr_flow(e, &sub_env).await? {
                                ExprOutcome::Value(v) => {
                                    sub_env.set_exit_code(if matches!(v, Val::Bool(false)) {
                                        1
                                    } else {
                                        0
                                    });
                                    results.push_value(v);
                                }
                                other => return Ok(other),
                            }
                        }
                        _ => match eval_stmt(stmt, &sub_env, false).await {
                            Ok(Flow::Normal) | Ok(Flow::ConditionFalse) => {}
                            // `exit` ends the substitution's subshell, not the shell.
                            Ok(Flow::Exit(code)) => {
                                env.set_exit_code(code as i64);
                                break;
                            }
                            Ok(flow) => return Ok(flow_into_outcome(flow)),
                            Err(e) => {
                                hard = Some(e);
                                break;
                            }
                        },
                    }
                    drain_captured(&mut rx, &mut results, env, &mut hard);
                    if hard.is_some() {
                        break;
                    }
                }
                drain_captured(&mut rx, &mut results, env, &mut hard);
                env.execution.record_substitution_status(env.exit_code());
                env.set_exit_code(status_before);
                if let Some(e) = hard {
                    return Err(e);
                }
                Ok(ExprOutcome::Value(results.into_value()))
            }
            Expr::VarWithModifier { name, modifier } => {
                let val = match eval_expr_flow(&Expr::Variable(name.clone()), env).await {
                    Ok(ExprOutcome::Value(val)) => val,
                    Ok(transfer) => return Ok(transfer),
                    // `${x:-default}` and friends exist to handle an unset name.
                    Err(error)
                        if error.code() == fshell_core::diagnostic::ErrorCode::VariableNotFound
                            && modifier.tolerates_unset() =>
                    {
                        Val::Null
                    }
                    Err(error) => return Err(error),
                };
                apply_modifier_async(name, val, modifier, env)
                    .await
                    .map(ExprOutcome::Value)
            }
            Expr::ProcessSubst {
                direction,
                pipeline,
            } => match direction {
                ProcessSubstDirection::Input => {
                    let tmp = tempfile::NamedTempFile::new()
                        .map_err(|e| EngineError::from(format!("process substitution: {}", e)))?;
                    let path = tmp.path().to_path_buf();
                    // The command sees the producer's bytes exactly as they
                    // left it, not re-framed values.
                    let out = crate::pipeline::collect_pipeline_bytes(pipeline, env).await?;
                    std::fs::write(&path, &out)
                        .map_err(|e| EngineError::from(format!("process substitution: {}", e)))?;
                    let temp_path = tmp.into_temp_path();
                    env.temp_files.lock().push(temp_path);
                    Ok(ExprOutcome::Value(Val::String(
                        path.to_string_lossy().to_string(),
                    )))
                }
                ProcessSubstDirection::Output => {
                    // `>(pipeline)` hands the command a writable path; the
                    // pipeline consumes what is written to it. An empty regular
                    // file could never do that, so use a FIFO: the command opens
                    // it for writing, the consumer reads until the writer closes.
                    let dir = tempfile::TempDir::new()
                        .map_err(|e| EngineError::from(format!("process substitution: {e}")))?;
                    let fifo = dir.path().join("fifo");
                    let c_path = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(
                        fifo.as_os_str(),
                    ))
                    .map_err(|_| {
                        EngineError::from("process substitution: invalid fifo path".to_string())
                    })?;
                    // SAFETY: `c_path` is a valid NUL-terminated filesystem path.
                    if unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) } != 0 {
                        return Err(EngineError::from(format!(
                            "process substitution: mkfifo: {}",
                            std::io::Error::last_os_error()
                        ))
                        .into());
                    }

                    let mut stages = Vec::with_capacity(pipeline.stages.len() + 1);
                    stages.push(PipelineStage::Read {
                        path: Expr::String(vec![fshell_core::StringPart::unquoted(
                            fifo.to_string_lossy().to_string(),
                        )]),
                    });
                    stages.extend(pipeline.stages.iter().cloned());
                    let consumer = fshell_core::Pipeline::new(stages);

                    let env_clone = env.clone();
                    tokio::task::spawn(async move {
                        // Keep the FIFO (and its directory) alive until the
                        // consumer finishes.
                        let _dir = dir;
                        let (out_tx, mut out_rx) = crate::pipe_channel(100);
                        let pipe = tokio::spawn(async move {
                            let _ = crate::execute_pipeline(&consumer, &env_clone, out_tx).await;
                        });
                        while let Some(payload) = out_rx.recv().await {
                            match payload {
                                PipelinePayload::Data(v) => write_val_stdout(&v),
                                PipelinePayload::Bytes(b) => {
                                    use std::io::Write;
                                    fshell_tty::mark_cursor_state_unknown_for_stdout_output(&b);
                                    let _ = std::io::stdout().write_all(&b);
                                }
                                PipelinePayload::Control(_) => {}
                            }
                        }
                        let _ = pipe.await;
                    });

                    Ok(ExprOutcome::Value(Val::String(
                        fifo.to_string_lossy().to_string(),
                    )))
                }
            },
            Expr::If {
                condition,
                then_body,
                else_body,
            } => {
                let old_errexit = {
                    let opts = env.options.read();
                    opts.errexit
                };
                if old_errexit {
                    let mut opts = env.options.write();
                    opts.errexit = false;
                }
                let cond_res = eval_expr_flow(condition, env).await;
                if old_errexit {
                    let mut opts = env.options.write();
                    opts.errexit = true;
                }
                let cond_val = match cond_res? {
                    ExprOutcome::Value(v) => v,
                    other => return Ok(other),
                };
                let is_truthy = val_to_bool(&cond_val)?;
                let body = if is_truthy {
                    then_body
                } else if let Some(else_body) = else_body {
                    else_body
                } else {
                    return Ok(ExprOutcome::Value(Val::Null));
                };
                // The value path for `if` (e.g. `let x = if c { 1 } else { 2 }`):
                // a value expression in the body supplies the result, and a
                // control transfer — from the body itself or from a statement in
                // it — propagates out to the enclosing function or statement
                // rather than being dropped.
                let mut result = Val::Null;
                for stmt in body {
                    match stmt.unpack() {
                        Stmt::Expr(e) => {
                            result = match eval_expr_flow(e, env).await? {
                                ExprOutcome::Value(v) => v,
                                other => return Ok(other),
                            };
                        }
                        _ => match eval_stmt(stmt, env, false).await? {
                            Flow::Normal => {}
                            flow => return Ok(flow_into_outcome(flow)),
                        },
                    }
                }
                Ok(ExprOutcome::Value(result))
            }

            Expr::AnsiCQuote(s) => Ok(ExprOutcome::Value(Val::String(parse_ansi_c_quote(s)))),
            Expr::RawMultiLineString(s) => Ok(ExprOutcome::Value(Val::String(s.clone()))),
            Expr::MultiLineString { parts } => {
                let res = interp_string!(parts, env, eval_async_flow);
                Ok(ExprOutcome::Value(Val::String(res)))
            }
            Expr::ArithmeticExpansion(inner) => {
                // The body is expanded first, then evaluated as shell
                // arithmetic by the evaluator both engines share.
                let text = eval_async_flow!(inner, env).to_text();
                crate::arithmetic::eval_arithmetic_expr(&text, env)
                    .map(|value| ExprOutcome::Value(Val::Int(value)))
                    .map_err(crate::arithmetic::to_engine_error)
                    .map_err(Diagnostic::from)
            }
        }
    })
}

/// Drain a captured `$(...)` statement list's output into `out`, recording the
/// first hard stage failure in `hard`.
/// What a command substitution collected, in order: text kept contiguous
/// exactly as it was written (a chunk boundary is not a line boundary), and
/// structured values as themselves.
#[derive(Default)]
struct Captured {
    pieces: Vec<CapturedPiece>,
}

enum CapturedPiece {
    Text(Vec<u8>),
    Value(Val),
}

impl Captured {
    fn push_bytes(&mut self, bytes: &[u8]) {
        match self.pieces.last_mut() {
            Some(CapturedPiece::Text(text)) => text.extend_from_slice(bytes),
            _ => self.pieces.push(CapturedPiece::Text(bytes.to_vec())),
        }
    }

    /// A string value is a line of text output; anything else stays typed.
    fn push_value(&mut self, value: Val) {
        match value {
            Val::String(line) => {
                self.push_bytes(line.as_bytes());
                if !line.ends_with('\n') {
                    self.push_bytes(b"\n");
                }
            }
            other => self.pieces.push(CapturedPiece::Value(other)),
        }
    }

    /// The substitution's single value: its text with trailing newlines
    /// removed, its one typed value, or — for several typed values — a list.
    fn into_value(self) -> Val {
        fn text(bytes: Vec<u8>) -> Val {
            let text = String::from_utf8_lossy(&bytes);
            Val::String(text.trim_end_matches('\n').to_string())
        }
        let mut pieces = self.pieces;
        match pieces.len() {
            0 => Val::String(String::new()),
            1 => match pieces.remove(0) {
                CapturedPiece::Text(bytes) => text(bytes),
                CapturedPiece::Value(value) => value,
            },
            _ => Val::List(
                pieces
                    .into_iter()
                    .map(|piece| match piece {
                        CapturedPiece::Text(bytes) => text(bytes),
                        CapturedPiece::Value(value) => value,
                    })
                    .collect(),
            ),
        }
    }
}

fn drain_captured(
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<PipelinePayload>,
    out: &mut Captured,
    env: &Env,
    hard: &mut Option<Diagnostic>,
) {
    while let Ok(payload) = rx.try_recv() {
        match payload {
            PipelinePayload::Data(v) => out.push_value((*v).clone()),
            PipelinePayload::Bytes(b) => out.push_bytes(&b),
            PipelinePayload::Control(crate::ControlPayload::Stderr(
                crate::StderrPayload::Bytes(bytes),
            )) => {
                crate::write_stderr_bytes(&bytes);
            }
            PipelinePayload::Control(crate::ControlPayload::Stderr(
                crate::StderrPayload::Text(text),
            )) => {
                crate::write_stderr_stream(&text);
            }
            PipelinePayload::Control(crate::ControlPayload::Diagnostic(diag)) => {
                crate::render_stage_diag(env, &diag);
                if let Some(crate::PipelineFailure::Hard(diag)) = crate::classify_diag(&diag, env)
                    && hard.is_none()
                {
                    *hard = Some(diag);
                }
            }
        }
    }
}

pub(crate) fn parse_ansi_c_quote(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some('\'') => out.push('\''),
                Some('\"') => out.push('\"'),
                Some('0') => out.push('\0'),
                Some('x') => {
                    let mut hex = String::new();
                    for _ in 0..2 {
                        if let Some(h) = chars.next() {
                            hex.push(h);
                        }
                    }
                    if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                        out.push(byte as char);
                    }
                }
                Some(c @ '0'..='7') => {
                    let mut oct = String::new();
                    oct.push(c);
                    for _ in 0..2 {
                        if let Some(o) = chars.next() {
                            oct.push(o);
                        }
                    }
                    if let Ok(byte) = u8::from_str_radix(&oct, 8) {
                        out.push(byte as char);
                    }
                }
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Match `val` against `pattern`, recording any `Bind` captures in `bindings`.
/// Returns false on mismatch; `bindings` may then hold partial captures and must
/// be discarded by the caller.
pub(crate) fn match_pattern_into(
    val: &Val,
    pattern: &fshell_core::MatchPattern,
    bindings: &mut FxHashMap<String, Val>,
) -> bool {
    match pattern {
        fshell_core::MatchPattern::Wildcard => true,
        fshell_core::MatchPattern::Bind(name) => {
            bindings.insert(name.clone(), val.clone());
            true
        }
        fshell_core::MatchPattern::Literal(lit) => match lit {
            fshell_core::LiteralPattern::Null => matches!(val, Val::Null),
            fshell_core::LiteralPattern::Bool(b) => matches!(val, Val::Bool(v) if v == b),
            fshell_core::LiteralPattern::Int(i) => matches!(val, Val::Int(v) if v == i),
            fshell_core::LiteralPattern::Float(f) => matches!(val, Val::Float(v) if v == f),
            fshell_core::LiteralPattern::String(s) => matches!(val, Val::String(v) if v == s),
        },
        fshell_core::MatchPattern::Map { fields, rest } => match val {
            Val::Map(map) => {
                for (field_name, field_pat) in fields {
                    match map.get(&ustr::ustr(field_name)) {
                        Some(field_val) => {
                            if !match_pattern_into(field_val, field_pat, bindings) {
                                return false;
                            }
                        }
                        None => return false,
                    }
                }
                *rest || fields.len() == map.len()
            }
            _ => false,
        },
    }
}

/// Whether `val` matches `pattern`, ignoring any captures. Kept for tests that
/// only need a boolean; production matching goes through `match_pattern_into`.
#[cfg(test)]
pub(crate) fn matches_pattern(val: &Val, pattern: &fshell_core::MatchPattern) -> bool {
    let mut bindings = FxHashMap::default();
    match_pattern_into(val, pattern, &mut bindings)
}

/// Equality for the `==`/`!=` operators.
///
/// `Int` and `Float` compare numerically so that `1 == 1.0` agrees with
/// `1 <= 1.0` (the ordering operators already promote across the two). Every
/// other pair falls back to structural equality. `NaN == NaN` is true, matching
/// `Val`'s `PartialEq`.
/// `l == r` as expressions and `filter` evaluate it: numbers compare by
/// value across integers and floats, everything else structurally.
pub fn values_equal(l: &Val, r: &Val) -> bool {
    fn as_float(v: &Val) -> Option<f64> {
        match v {
            Val::Float(f) => Some(*f),
            Val::Int(i) => Some(*i as f64),
            _ => None,
        }
    }
    match (as_float(l), as_float(r)) {
        (Some(a), Some(b)) => (a.is_nan() && b.is_nan()) || a == b,
        _ => l == r,
    }
}

/// How two values order under `<`, `<=`, `>` and `>=`: two Ints exactly, a
/// number pair otherwise as Floats, strings lexically. `None` is unordered
/// (a NaN), which makes every comparison false.
fn order(l: &Val, r: &Val) -> Result<Option<std::cmp::Ordering>, Diagnostic> {
    match (l, r) {
        (Val::Int(a), Val::Int(b)) => Ok(Some(a.cmp(b))),
        (Val::Int(a), Val::Float(b)) => Ok((*a as f64).partial_cmp(b)),
        (Val::Float(a), Val::Int(b)) => Ok(a.partial_cmp(&(*b as f64))),
        (Val::Float(a), Val::Float(b)) => Ok(a.partial_cmp(b)),
        (Val::String(a), Val::String(b)) => Ok(Some(a.cmp(b))),
        _ => Err(EngineError::TypeMismatch {
            expected: "Comparable types (Int, Float, or String)".to_string(),
            found: format!("{l:?}, {r:?}"),
            span: None,
        }
        .into()),
    }
}

pub(crate) fn eval_binop(op: BinOp, l: Val, r: Val) -> Result<Val, Diagnostic> {
    match op {
        BinOp::Add => match (l, r) {
            (Val::Int(a), Val::Int(b)) => a.checked_add(b).map(Val::Int).ok_or_else(|| {
                EngineError::NumericOverflow {
                    message: "Integer overflow in addition".to_string(),
                    span: None,
                }
                .into()
            }),
            (Val::Float(a), Val::Float(b)) => Ok(Val::Float(a + b)),
            // Mixed Int+Float: promote Int to Float
            (Val::Int(a), Val::Float(b)) => Ok(Val::Float(a as f64 + b)),
            (Val::Float(a), Val::Int(b)) => Ok(Val::Float(a + b as f64)),
            (Val::String(a), Val::String(b)) => Ok(Val::String(a + &b)),
            (Val::List(mut a), Val::List(b)) => {
                a.extend(b);
                Ok(Val::List(a))
            }
            other => Err(operand_error(op, &other)),
        },
        BinOp::Sub => match (l, r) {
            (Val::Int(a), Val::Int(b)) => a.checked_sub(b).map(Val::Int).ok_or_else(|| {
                EngineError::NumericOverflow {
                    message: "Integer overflow in subtraction".to_string(),
                    span: None,
                }
                .into()
            }),
            (Val::Float(a), Val::Float(b)) => Ok(Val::Float(a - b)),
            (Val::Int(a), Val::Float(b)) => Ok(Val::Float(a as f64 - b)),
            (Val::Float(a), Val::Int(b)) => Ok(Val::Float(a - b as f64)),
            other => Err(operand_error(op, &other)),
        },
        BinOp::Mul => match (l, r) {
            (Val::Int(a), Val::Int(b)) => a.checked_mul(b).map(Val::Int).ok_or_else(|| {
                EngineError::NumericOverflow {
                    message: "Integer overflow in multiplication".to_string(),
                    span: None,
                }
                .into()
            }),
            (Val::Float(a), Val::Float(b)) => Ok(Val::Float(a * b)),
            (Val::Int(a), Val::Float(b)) => Ok(Val::Float(a as f64 * b)),
            (Val::Float(a), Val::Int(b)) => Ok(Val::Float(a * b as f64)),
            other => Err(operand_error(op, &other)),
        },
        BinOp::Div => match (l, r) {
            (Val::Int(a), Val::Int(b)) => {
                if b == 0 {
                    Err(EngineError::DivisionByZero { span: None }.into())
                } else {
                    a.checked_div(b).map(Val::Int).ok_or_else(|| {
                        EngineError::NumericOverflow {
                            message: "Integer overflow in division".to_string(),
                            span: None,
                        }
                        .into()
                    })
                }
            }
            (Val::Float(a), Val::Float(b)) => {
                if b == 0.0 {
                    Err(EngineError::DivisionByZero { span: None }.into())
                } else {
                    Ok(Val::Float(a / b))
                }
            }
            (Val::Int(a), Val::Float(b)) => {
                if b == 0.0 {
                    Err(EngineError::DivisionByZero { span: None }.into())
                } else {
                    Ok(Val::Float(a as f64 / b))
                }
            }
            (Val::Float(a), Val::Int(b)) => {
                if b == 0 {
                    Err(EngineError::DivisionByZero { span: None }.into())
                } else {
                    Ok(Val::Float(a / b as f64))
                }
            }
            other => Err(operand_error(op, &other)),
        },
        BinOp::Eq => Ok(Val::Bool(values_equal(&l, &r))),
        BinOp::Neq => Ok(Val::Bool(!values_equal(&l, &r))),
        BinOp::Lt => order(&l, &r).map(|o| Val::Bool(o.is_some_and(|o| o.is_lt()))),
        BinOp::Lte => order(&l, &r).map(|o| Val::Bool(o.is_some_and(|o| o.is_le()))),
        BinOp::Gt => order(&l, &r).map(|o| Val::Bool(o.is_some_and(|o| o.is_gt()))),
        BinOp::Gte => order(&l, &r).map(|o| Val::Bool(o.is_some_and(|o| o.is_ge()))),
        BinOp::ReMatch => crate::patterns::regex(&r.to_text())
            .map(|re| regex_matches(&l, &re))
            .map_err(|error| invalid_regex(error).into()),
        BinOp::And => {
            let a = val_to_bool(&l)?;
            let b = val_to_bool(&r)?;
            Ok(Val::Bool(a && b))
        }
        BinOp::Or => {
            let a = val_to_bool(&l)?;
            let b = val_to_bool(&r)?;
            Ok(Val::Bool(a || b))
        }
    }
}

/// `subject ~ pattern`: whether the pattern matches the subject's text.
pub(crate) fn regex_matches(subject: &Val, pattern: &regex::Regex) -> Val {
    Val::Bool(pattern.is_match(&subject.to_text()))
}

/// `subject ~ pattern` as expressions and `filter` evaluate it, or `None`
/// when `pattern` is not a regular expression.
pub fn pattern_matches(subject: &Val, pattern: &str) -> Option<bool> {
    let pattern = crate::patterns::regex(pattern).ok()?;
    Some(pattern.is_match(&subject.to_text()))
}

pub(crate) fn invalid_regex(error: regex::Error) -> EngineError {
    EngineError::from(format!("Invalid regex pattern: {}", error))
}

/// Check for SIGINT at loop boundaries.
pub(crate) fn check_sigint(env: &Env) -> bool {
    if env.pipeline_cancelled() {
        env.take_pending_sigint();
        env.set_exit_code(130);
        true
    } else {
        false
    }
}

/// Evaluate a list of statements as a loop body iteration.
/// Returns `Ok(Flow::Normal)` to keep looping, `Ok(Flow::Break(_))` to stop,
/// `Ok(Flow::Continue(_))` to start the next iteration, or any other flow /
/// error propagates to the loop's caller.
pub(crate) async fn eval_loop_body(body: &[Stmt], env: &Env) -> Result<Flow, Diagnostic> {
    if check_sigint(env) {
        return Ok(Flow::Interrupted);
    }
    for stmt in body {
        if check_sigint(env) {
            return Ok(Flow::Interrupted);
        }
        let res = if let Some(r) = try_eval_stmt_sync(stmt, env, false) {
            r
        } else {
            eval_stmt(stmt, env, false).await
        };
        match res {
            Ok(Flow::Normal) => {
                if let exit @ Flow::Exit(_) = complete_statement(stmt, env) {
                    return Ok(exit);
                }
                if env.exit_code() == 130 {
                    return Ok(Flow::Interrupted);
                }
                if check_sigint(env) {
                    return Ok(Flow::Interrupted);
                }
            }
            Ok(flow @ Flow::Break(_)) => {
                if check_sigint(env) {
                    return Ok(Flow::Interrupted);
                }
                return Ok(flow);
            }
            Ok(flow) => return Ok(flow),
            Err(e) => return Err(e),
        }
    }
    Ok(Flow::Normal)
}

/// Keep the value a statement produced, so the next one reaches it as `_`.
///
/// `let rows = du | sort size desc` makes `$rows` and `$_` the same list: `_`
/// is the last result, not the last command.
pub(crate) fn remember_result(env: &Env, value: &Val) {
    if matches!(value, Val::Null) {
        return;
    }
    env.vars.write().insert("_".to_string(), value.clone());
}

/// Give a `local` declaration its value in the current frame, or as a global
/// when no function is running.
fn bind_local(env: &Env, name: &str, value: Val) {
    if let Some(locals) = &env.local_vars {
        locals.declare(name, value);
    } else {
        env.vars.write().insert(name.to_string(), value);
    }
}

/// Bind a `let`: check the declared type, publish the value as `_`, and update
/// the innermost binding or declare a global.
/// Check a declared variable's value against its annotation. A mismatch names
/// the variable and points at the value.
fn check_declared(
    name: &str,
    value: &Val,
    constraint: Option<&fshell_core::ast::TypeConstraint>,
    expr: Option<&Expr>,
) -> Result<(), Diagnostic> {
    let Some(constraint) = constraint else {
        return Ok(());
    };
    check_type_constraint(value, constraint).map_err(|error| {
        let error = crate::function::in_context(error, &format!("`{name}`"));
        with_diagnostic_span(error, expr.and_then(|expr| strip_expr_spans(expr).1))
    })
}

fn bind_let(
    env: &Env,
    name: &str,
    ty: Option<&fshell_core::ast::TypeConstraint>,
    expr: &Expr,
    value: Val,
) -> Result<Flow, Diagnostic> {
    check_declared(name, &value, ty, Some(expr))?;
    remember_result(env, &value);
    if let Some(locals) = &env.local_vars
        && locals.update(name, value.clone())
    {
        return Ok(Flow::Normal);
    }
    env.vars.write().insert(name.to_string(), value);
    Ok(Flow::Normal)
}

/// Bind `name = value`: the innermost binding that holds the name, or a new
/// global variable. A global assignment publishes its value as `_`, like `let`.
fn bind_assignment(env: &Env, name: &str, value: Val) -> Flow {
    if let Some(locals) = &env.local_vars
        && locals.update(name, value.clone())
    {
        return Flow::Normal;
    }
    remember_result(env, &value);
    {
        let mut vars = env.vars.write();
        if let Some(entry) = vars.get_mut(name) {
            *entry = value;
            return Flow::Normal;
        }
        // POSIX/bash semantics: a bare `NAME=value` declares the variable.
        // fsh historically required `let`; match bash so real scripts run, but
        // nudge once toward the native form.
        vars.insert(name.to_string(), value);
    }
    warn_auto_declare(env, name);
    Flow::Normal
}

/// Publish the outcome of a value statement: `_`, its exit status, and `errexit`.
fn publish_value_status(env: &Env, value: &Val) -> Result<Flow, Diagnostic> {
    remember_result(env, value);
    let code = match value {
        Val::Bool(false) => 1,
        _ => 0,
    };
    env.set_exit_code(code);
    if env.options.read().errexit && code != 0 {
        return Ok(Flow::Exit(code as i32));
    }
    Ok(Flow::Normal)
}

/// The status a value names for `exit`.
fn requested_exit_status(value: &Val) -> Result<i32, EngineError> {
    match value {
        Val::Int(code) => Ok(*code as i32),
        Val::Float(code) => Ok(*code as i32),
        other => Err(EngineError::TypeMismatch {
            expected: "Int or Float".to_string(),
            found: other.type_name().to_string(),
            span: None,
        }),
    }
}

pub(crate) fn try_eval_stmt_sync(
    stmt: &Stmt,
    env: &Env,
    _unsafe_context: bool,
) -> Option<Result<Flow, Diagnostic>> {
    let (cur, span) = strip_stmt_spans(stmt);
    let res = fshell_core::stack::guarded(|| try_eval_stmt_sync_inner(cur, env, _unsafe_context))?;
    Some(
        res.map(|flow| flow.located(span.as_ref()))
            .map_err(|err| with_diagnostic_span(err, span)),
    )
}

fn try_eval_stmt_sync_inner(
    stmt: &Stmt,
    env: &Env,
    _unsafe_context: bool,
) -> Option<Result<Flow, Diagnostic>> {
    match stmt {
        Stmt::Local { name, ty, expr } => {
            let val = if let Some(expr) = expr {
                let val_res = try_eval_sync(expr, env)?;
                match val_res {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                }
            } else {
                Val::Null
            };
            if let Err(error) = check_declared(name, &val, ty.as_ref(), expr.as_ref()) {
                return Some(Err(error));
            }
            bind_local(env, name, val);
            Some(Ok(Flow::Normal))
        }
        Stmt::Let { name, ty, expr } => {
            if let Err(error) = check_assignable(name) {
                return Some(Err(error));
            }
            let val_res = try_eval_sync(expr, env)?;
            let val = match val_res {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            env.set_exit_code(0);
            Some(bind_let(env, name, ty.as_ref(), expr, val))
        }
        Stmt::Assign { name, expr } => {
            if let Err(error) = check_assignable(name) {
                return Some(Err(error));
            }
            let val_res = try_eval_sync(expr, env)?;
            let val = match val_res {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            env.set_exit_code(0);
            Some(Ok(bind_assignment(env, name, val)))
        }
        Stmt::Update { name, op, expr } => {
            if let Err(error) = check_assignable(name) {
                return Some(Err(error));
            }
            let val = match try_eval_sync(expr, env)? {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            Some(update_variable(env, name, *op, val).map(|()| Flow::Normal))
        }
        Stmt::Break => Some(Ok(Flow::Break(None))),
        Stmt::Continue => Some(Ok(Flow::Continue(None))),
        Stmt::Return(expr) => {
            let val_res = try_eval_sync(expr, env)?;
            let val = match val_res {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Flow::Return(val, None)))
        }
        Stmt::Exit(expr_opt) => {
            let code = if let Some(expr) = expr_opt {
                let val_res = try_eval_sync(expr, env)?;
                let val = match val_res {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                };
                match requested_exit_status(&val) {
                    Ok(code) => code,
                    Err(error) => return Some(Err(error.into())),
                }
            } else {
                // A bare `exit` leaves with the last command's status.
                env.exit_code() as i32
            };
            env.set_exit_code(code as i64);
            Some(Ok(Flow::Exit(code)))
        }
        Stmt::Expr(expr) => {
            if matches!(expr.unpack(), Expr::Pipeline(_) | Expr::InlinePipeline(_)) {
                None
            } else if matches!(expr.unpack(), Expr::If { .. }) {
                // A composite publishes its body's status, which the statement
                // evaluator owns: there is one definition of that, not two.
                None
            } else {
                let val_res = try_eval_sync(expr, env)?;
                let val = match val_res {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                };
                Some(publish_value_status(env, &val))
            }
        }
        Stmt::Comment(_) => Some(Ok(Flow::Normal)),
        _ => None,
    }
}

/// Append the bytes `value` contributes to stdout: blobs pass through, every
/// other value is one line of its external rendering.
pub(crate) fn append_val_stdout(value: &Val, out: &mut Vec<u8>) {
    match value {
        Val::Blob(bytes) => out.extend_from_slice(bytes),
        Val::String(text) => {
            out.extend_from_slice(text.as_bytes());
            out.push(b'\n');
        }
        other => {
            out.extend_from_slice(external_text(other).as_bytes());
            out.push(b'\n');
        }
    }
}

/// Write a streaming pipeline value to the real stdout, preserving binary
/// Blob bytes verbatim (no coercion, no added newline).
pub(crate) fn write_val_stdout(v: &Val) {
    use std::io::Write;
    let mut bytes = Vec::new();
    append_val_stdout(v, &mut bytes);
    if matches!(v, Val::Blob(_)) {
        fshell_tty::mark_cursor_state_unknown_for_stdout_output(&bytes);
    }
    let out = std::io::stdout();
    let mut h = out.lock();
    let _ = h.write_all(&bytes);
    let _ = h.flush();
}

/// The text a command substitution contributes to a word.
///
/// The bytes a command wrote, not the values fsh captured: items leave
/// newline-separated (the external boundary) and trailing newlines are stripped,
/// exactly as POSIX strips `$(...)`.
fn substitution_text(v: &Val) -> String {
    external_text(v).trim_end_matches('\n').to_string()
}

/// Render a value as it should leave the shell.
///
/// This is the external byte boundary, and it is the same rendering a map
/// expression prints: a map is an ordinary JSON object, a list stays one item
/// per line (so a list of strings pipes straight into Unix tools), and every
/// other value uses its text form. The tagged `{type, value}` serde envelope is
/// internal and never crosses this boundary.
pub fn external_text(v: &Val) -> String {
    v.to_text()
}

/// Core statement evaluator.
pub fn eval_stmt<'a>(
    stmt: &'a Stmt,
    env: &'a Env,
    unsafe_context: bool,
) -> Pin<Box<dyn Future<Output = Result<Flow, Diagnostic>> + Send + 'a>> {
    // A trapped signal's action runs between statements, never inside one.
    if crate::traps::pending() {
        return Box::pin(async move {
            if let Some(code) = crate::traps::run_pending(env).await? {
                env.set_exit_code(i64::from(code));
                return Ok(Flow::Exit(code));
            }
            eval_stmt(stmt, env, unsafe_context).await
        });
    }
    if let Some(res) = try_eval_stmt_sync(stmt, env, unsafe_context) {
        return Box::pin(async move { res });
    }
    let (cur, span) = strip_stmt_spans(stmt);
    if span.is_some() {
        return Box::pin(async move {
            let res = eval_stmt(cur, env, unsafe_context).await;
            res.map(|flow| flow.located(span.as_ref()))
                .map_err(|err| with_diagnostic_span(err, span))
        });
    }
    Box::pin(async move { eval_stmt_inner(cur, env, unsafe_context).await })
}

/// Whether a statement publishes a status when it completes.
///
/// A pipeline publishes its finalized status, a value expression publishes 0 or 1
/// for its value, a nested composite publishes its own body's, and a command-form
/// construct publishes what the command did. Everything else — `let`, `x = 1`,
/// `fn`, a declaration — has no status of its own, so it completes successfully.
///
/// This is what defines a composite statement's status once, for every composite:
/// the status of the statement it executed last.
pub(crate) fn publishes_own_status(stmt: &Stmt) -> bool {
    matches!(
        stmt.unpack(),
        Stmt::Expr(_)
            | Stmt::Let { .. }
            | Stmt::Assign { .. }
            | Stmt::While { .. }
            | Stmt::For { .. }
            | Stmt::TryCatch { .. }
            | Stmt::Unsafe { .. }
            | Stmt::WithCaps { .. }
            | Stmt::Match { .. }
            | Stmt::Source { .. }
            | Stmt::PosixBlock { .. }
            | Stmt::And(..)
            | Stmt::Or(..)
    )
}

/// Finish a statement that completed normally, wherever it ran: one with no
/// status of its own succeeds, and under `set -e` a simple statement that
/// failed ends the shell.
///
/// A composite (`if`, a loop, `try`) never triggers `-e` by its own status:
/// that status is its body's last, which already had the chance, and a
/// failure the body was allowed to ignore (`false && x`) stays ignored.
pub(crate) fn complete_statement(stmt: &Stmt, env: &Env) -> Flow {
    if !publishes_own_status(stmt) {
        env.set_exit_code(0);
        return Flow::Normal;
    }
    let code = env.exit_code();
    let simple = match stmt.unpack() {
        Stmt::Expr(expr) => !matches!(expr.unpack(), Expr::If { .. }),
        Stmt::Let { .. } | Stmt::Assign { .. } | Stmt::PosixBlock { .. } => true,
        _ => false,
    };
    if code != 0 && simple && env.options.read().errexit {
        Flow::Exit(code as i32)
    } else {
        Flow::Normal
    }
}

/// Run a `try` body: a statement's status is published exactly as at the top
/// level, and only a real failure stops it.
async fn eval_try_body(body: &[Stmt], env: &Env) -> Result<Flow, Diagnostic> {
    env.set_exit_code(0);
    for stmt in body {
        match eval_stmt(stmt, env, false).await {
            Ok(Flow::Normal) => {
                if let exit @ Flow::Exit(_) = complete_statement(stmt, env) {
                    return Ok(exit);
                }
            }
            Ok(flow) => return Ok(flow),
            Err(error) => return Err(error),
        }
    }
    Ok(Flow::Normal)
}

/// Run a `finally` body, then decide what the statement yields.
///
/// A control transfer in `finally` wins. A failure there becomes the cause of
/// the original failure, or the result when the body succeeded. An interrupt
/// cannot be replaced: cleanup runs, its failure is shown, and 130 stands.
async fn run_finally(
    env: &Env,
    finally_body: Option<&[Stmt]>,
    outcome: Result<Flow, Diagnostic>,
) -> Result<Flow, Diagnostic> {
    let Some(body) = finally_body else {
        return outcome;
    };
    let interrupted = matches!(&outcome, Ok(Flow::Interrupted));
    let mut transfer = Flow::Normal;
    let mut failure = None;
    for stmt in body {
        // A second Ctrl+C aborts cleanup immediately.
        if interrupted && check_sigint(env) {
            break;
        }
        match eval_stmt(stmt, env, false).await {
            Ok(Flow::Normal) => {
                if let exit @ Flow::Exit(_) = complete_statement(stmt, env) {
                    transfer = exit;
                    break;
                }
            }
            Ok(Flow::ConditionFalse) => {}
            Ok(flow) => {
                transfer = flow;
                break;
            }
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    if interrupted {
        if let Some(error) = failure {
            env.render_diagnostic(&error);
        }
        env.set_exit_code(130);
        return Ok(Flow::Interrupted);
    }
    if let Some(error) = failure {
        return match outcome {
            Err(original) => Err(original.with_cause(error)),
            Ok(_) => Err(error),
        };
    }
    if transfer.is_normal() {
        outcome
    } else {
        Ok(transfer)
    }
}

/// Run a `{ ... }` body the way the script driver runs a script: every statement
/// that completes publishes its status.
///
/// A composite statement's status is the status of the statement it executed
/// last, so its body cannot be run by the bare evaluator: a child that publishes
/// no value (`x = 1`) would leave the status where the previous statement put it.
/// A body that runs nothing at all completes successfully (`if false { ... }`).
pub(crate) async fn eval_publishing_block(
    body: &[Stmt],
    env: &Env,
    unsafe_context: bool,
) -> Result<Flow, Diagnostic> {
    let mut completed = false;
    for stmt in body {
        match eval_stmt(stmt, env, unsafe_context).await? {
            Flow::Normal => {}
            flow => return Ok(flow),
        }
        completed = true;
        if let exit @ Flow::Exit(_) = complete_statement(stmt, env) {
            return Ok(exit);
        }
    }
    if !completed {
        env.set_exit_code(0);
    }
    Ok(Flow::Normal)
}

/// `source`: run a local file or a URL in this shell. The text is read
/// once; that one copy is checked against the capabilities, matched against
/// the trust profile and executed.
async fn source(spelled: &str, bash: bool, env: &Env) -> Result<Flow, Diagnostic> {
    let content = if spelled.starts_with("http://") || spelled.starts_with("https://") {
        match fetch_source(spelled, env).await? {
            Ok(content) => SourceText::Remote(content),
            Err(error) => return source_failure(env, error),
        }
    } else {
        let path = if spelled == "~" {
            env.home_dir()
        } else if let Some(rest) = spelled.strip_prefix("~/") {
            env.home_dir().join(rest)
        } else {
            env.resolve_path(spelled)
        };
        env.enforce_capability("source", crate::CapAction::ReadFile(path.clone()))?;
        match tokio::fs::read_to_string(&path).await {
            Ok(content) => SourceText::Local(path, content),
            Err(error) => return source_failure(env, Diagnostic::from_io(spelled, &error)),
        }
    };
    let text = content.text();
    let source_name = match &content {
        SourceText::Local(path, _) => path.to_string_lossy().into_owned(),
        SourceText::Remote(_) => spelled.to_string(),
    };

    if bash || crate::login::looks_like_posix(text) {
        let Some(handler) = crate::posix_handler() else {
            return source_failure(
                env,
                Diagnostic::engine(
                    fshell_core::diagnostic::ErrorCode::EngineFailure,
                    format!("{spelled}: the POSIX engine is not registered"),
                ),
            );
        };
        let file = Arc::new(fshell_core::span::SourceFile::new(source_name, text));
        return match handler(file, Vec::new(), env.clone(), false).await {
            Ok((code, _)) => {
                env.set_exit_code(code as i64);
                Ok(Flow::Normal)
            }
            Err(error) => source_failure(env, error.diagnostic()),
        };
    }

    let cached = match &content {
        SourceText::Local(path, _) => env.ast_cache.write().get(path, text),
        SourceText::Remote(_) => None,
    };
    let stmts: Arc<[Stmt]> = match cached {
        Some(stmts) => stmts,
        None => match fshell_core::Parser::new(text)
            .with_source(Arc::new(fshell_core::span::SourceFile::new(
                source_name,
                text,
            )))
            .parse_statements()
        {
            Ok(mut stmts) => {
                merge_adjacent_setopt(&mut stmts);
                let stmts: Arc<[Stmt]> = stmts.into();
                if let SourceText::Local(path, _) = &content {
                    env.ast_cache
                        .write()
                        .insert(path.clone(), text, Arc::clone(&stmts));
                }
                stmts
            }
            Err(error) => return source_failure(env, EngineError::from(error).diagnostic()),
        },
    };
    if env.options.read().noexec {
        return Ok(Flow::Normal);
    }

    let trusted = match &content {
        SourceText::Local(path, text) => crate::suggestions::is_script_trusted(path, text),
        SourceText::Remote(_) => false,
    };
    let _source_guard = ProfilerState::guard_with(&env.profiler, ProfilerCategory::Source, || {
        format!("source {spelled}")
    });
    // An empty sourced file completes successfully; a file with commands
    // leaves the last command's status behind.
    env.set_exit_code(0);
    let run = async {
        for stmt in stmts.iter() {
            let _stmt_guard =
                ProfilerState::guard_with(&env.profiler, ProfilerCategory::Source, || {
                    stmt_label(stmt)
                });
            let flow = Box::pin(eval_stmt(stmt, env, false)).await?;
            if !flow.is_normal() {
                return Ok(flow);
            }
        }
        Ok(Flow::Normal)
    };
    if trusted {
        IS_TRUSTED_CONTEXT.scope(true, run).await
    } else {
        run.await
    }
}

/// Fetch a `source` URL. The outer error is a capability denial; the inner one
/// is a fetch failure reported like any other unreadable source.
#[cfg(feature = "http")]
async fn fetch_source(spelled: &str, env: &Env) -> Result<Result<String, Diagnostic>, EngineError> {
    let host = spelled
        .parse::<ureq::http::Uri>()
        .ok()
        .and_then(|uri| uri.host().map(str::to_string));
    let Some(host) = host else {
        return Ok(Err(Diagnostic::for_code(
            fshell_core::diagnostic::ErrorCode::InvalidArgument,
            format!("{spelled}: invalid URL"),
        )));
    };
    env.enforce_capability("source", crate::CapAction::Network(host))?;
    let url = spelled.to_string();
    Ok(
        match tokio::task::spawn_blocking(move || {
            let response = ureq::get(&url)
                .call()
                .map_err(|error| format!("failed to fetch {url}: {error}"))?;
            response
                .into_body()
                .read_to_string()
                .map_err(|error| format!("failed to read response: {error}"))
        })
        .await
        {
            Ok(result) => result.map_err(|message| {
                Diagnostic::for_code(fshell_core::diagnostic::ErrorCode::IoError, message)
            }),
            Err(error) => Err(Diagnostic::engine(
                fshell_core::diagnostic::ErrorCode::EngineFailure,
                format!("{spelled}: fetch task failed: {error}"),
            )),
        },
    )
}

/// Without the `http` feature the binary carries no HTTP or TLS stack, so a
/// URL is refused before any capability or network decision is made.
#[cfg(not(feature = "http"))]
async fn fetch_source(
    spelled: &str,
    _env: &Env,
) -> Result<Result<String, Diagnostic>, EngineError> {
    Ok(Err(Diagnostic::for_code(
        fshell_core::diagnostic::ErrorCode::InvalidArgument,
        format!("{spelled}: sourcing a URL requires fsh built with the `http` feature"),
    )))
}

enum SourceText {
    Local(std::path::PathBuf, String),
    Remote(String),
}

impl SourceText {
    fn text(&self) -> &str {
        match self {
            Self::Local(_, text) | Self::Remote(text) => text,
        }
    }
}

/// Report a `source` failure as a command failure: a diagnostic on stderr and
/// a failing status. A missing or malformed sourced file must not abort the
/// rest of the script, so `source missing || fallback` can recover exactly as
/// it does in a POSIX shell.
/// A file `source` could not read or parse is the statement's failure, not
/// an unwinding error: it is reported and leaves status 1.
fn source_failure(env: &Env, diagnostic: Diagnostic) -> Result<Flow, Diagnostic> {
    env.report_diagnostic(&diagnostic);
    env.set_exit_code(1);
    Ok(Flow::Normal)
}

async fn eval_stmt_inner(stmt: &Stmt, env: &Env, unsafe_context: bool) -> Result<Flow, Diagnostic> {
    let (cur, span) = strip_stmt_spans(stmt);
    let res: Result<Flow, Diagnostic> = match cur {
        Stmt::Spanned { .. } => unreachable!("Spanned should have been stripped"),
        Stmt::Local { name, ty, expr } => {
            let val = if let Some(expr) = expr {
                eval_rhs!(expr, env)
            } else {
                Val::Null
            };
            check_declared(name, &val, ty.as_ref(), expr.as_ref())?;
            bind_local(env, name, val);
            Ok(Flow::Normal)
        }
        Stmt::Let { name, ty, expr } => {
            check_assignable(name)?;
            env.execution.take_substitution_status();
            let val = eval_rhs!(expr, env);
            // An assignment's status is its last substitution's, or success.
            env.set_exit_code(env.execution.take_substitution_status().unwrap_or(0));
            bind_let(env, name, ty.as_ref(), expr, val)
        }
        Stmt::Assign { name, expr } => {
            check_assignable(name)?;
            env.execution.take_substitution_status();
            let val = eval_rhs!(expr, env);
            // An assignment's status is its last substitution's, or success.
            env.set_exit_code(env.execution.take_substitution_status().unwrap_or(0));
            Ok(bind_assignment(env, name, val))
        }
        Stmt::Update { name, op, expr } => {
            check_assignable(name)?;
            let val = eval_rhs!(expr, env);
            update_variable(env, name, *op, val)?;
            Ok(Flow::Normal)
        }
        Stmt::FnDef {
            name,
            params,
            ret_type,
            body,
        } => {
            // Native and POSIX functions have separate representations. A
            // native definition replaces a same-named POSIX function without
            // encoding the distinction in a synthetic comment statement.
            env.posix_fns.write().remove(name);
            let mut fns = env.fns.write();
            fns.insert(
                name.clone(),
                Arc::new(crate::FnDef {
                    params: params.clone(),
                    ret_type: ret_type.clone(),
                    body: body.clone(),
                }),
            );
            Ok(Flow::Normal)
        }
        // `-e` is suspended for the left side only: the right side is the
        // list's last command, and its failure counts.
        Stmt::And(a, b) => {
            let res = {
                let _guard = ErrexitRestoreGuard::new(env)?;
                eval_stmt(a, env, unsafe_context).await
            };
            let flow = res?;
            if !flow.is_normal() {
                // Logical false, or a control-flow signal: `&&` short-
                // circuits and the outcome propagates unchanged.
                return Ok(flow);
            }
            let last_ec = env.exit_code();
            if last_ec == 0 {
                eval_stmt(b, env, unsafe_context).await
            } else {
                Ok(Flow::Normal)
            }
        }
        Stmt::Or(a, b) => {
            let res = {
                let _guard = ErrexitRestoreGuard::new(env)?;
                eval_stmt(a, env, unsafe_context).await
            };
            match res {
                // Signals other than logical false propagate untouched.
                Ok(
                    flow @ (Flow::Break(_)
                    | Flow::Continue(_)
                    | Flow::Return(..)
                    | Flow::Exit(_)
                    | Flow::Interrupted),
                ) => Ok(flow),
                // A normal completion consults $?; only logical false runs
                // the right side. Hard errors remain structured errors so
                // `||` cannot hide diagnostics or bypass `try`/`catch`.
                Ok(Flow::Normal) => {
                    let last_ec = env.exit_code();
                    if last_ec != 0 {
                        eval_stmt(b, env, unsafe_context).await
                    } else {
                        Ok(Flow::Normal)
                    }
                }
                Ok(Flow::ConditionFalse) => eval_stmt(b, env, unsafe_context).await,
                Err(error) => Err(error),
            }
        }
        Stmt::Comment(_) => Ok(Flow::Normal),
        Stmt::Expr(expr) => match expr.unpack() {
            Expr::If {
                condition,
                then_body,
                else_body,
            } => {
                let cond_val = eval_rhs!(condition, env);
                let is_truthy = val_to_bool(&cond_val)?;
                let body = if is_truthy {
                    then_body
                } else if let Some(else_body) = else_body {
                    else_body
                } else {
                    // No branch ran, so the `if` completed successfully.
                    return eval_publishing_block(&[], env, false).await;
                };
                eval_publishing_block(body, env, false).await
            }
            Expr::Pipeline(pipeline) | Expr::InlinePipeline(pipeline) => {
                if let Some(result) = try_run_startup_builtin(pipeline, env).await {
                    result
                } else {
                    crate::pipeline::run_pipeline_statement(pipeline, env).await
                }
            }
            _ => {
                let val = eval_rhs!(expr, env);
                publish_value_status(env, &val)
            }
        },
        Stmt::TryCatch {
            try_body,
            catch,
            finally_body,
        } => {
            let catching_status = catch.as_ref().is_some_and(|catch| catch.status);
            let body_env = if catching_status {
                let mut scoped = env.clone();
                scoped.catch_command_failures = true;
                scoped
            } else {
                env.clone()
            };
            let outcome = eval_try_body(try_body, &body_env).await;
            let outcome = match outcome {
                Ok(flow) => Ok(flow),
                Err(diag) => {
                    let effective = env.classify(&diag);
                    let caught = match effective.class {
                        fshell_core::diagnostic::FailureClass::Engine => true,
                        fshell_core::diagnostic::FailureClass::Command { .. } => catching_status,
                        fshell_core::diagnostic::FailureClass::Advisory => false,
                    };
                    match catch.as_ref().filter(|_| caught) {
                        Some(catch) => {
                            env.record_diagnostic(&diag);
                            let err_val = env.diagnostic_record(&diag);
                            // The binding is scoped to the catch body, and
                            // `return`/`exit`/`break` inside it propagates.
                            let catch_env =
                                env.push_scope(crate::Frame::single(&catch.var, err_val));
                            eval_publishing_block(&catch.body, &catch_env, false).await
                        }
                        None => Err(diag),
                    }
                }
            };
            run_finally(env, finally_body.as_deref(), outcome).await
        }
        Stmt::WithCaps { caps, body } => {
            // Build a scoped capability registry: the current grants plus the
            // requested ones. The shared registry is never mutated, so a `with
            // caps` block cannot leak privileges to concurrent tasks (background
            // jobs, reactive cells) and a later block cannot revoke another's
            // grants.
            let mut granted = Vec::new();
            for cap_expr in caps {
                let span = match cap_expr {
                    Expr::Spanned { span, .. } => Some(span.clone()),
                    _ => None,
                };
                let val = eval_rhs!(cap_expr, env);
                let items = match val {
                    Val::List(list) => list,
                    other => vec![other],
                };
                for item in items {
                    granted.push(match item {
                        Val::Capability(handle) => handle,
                        Val::String(tag) => env.capability_from_tag(&tag).ok_or_else(|| {
                            EngineError::TypeMismatch {
                                expected: "a capability tag such as `fs.read:/etc` or `net.all`"
                                    .to_string(),
                                found: format!("`{tag}`"),
                                span: span.clone(),
                            }
                        })?,
                        other => {
                            return Err(EngineError::TypeMismatch {
                                expected: "a capability or a capability tag".to_string(),
                                found: other.type_name().to_string(),
                                span: span.clone(),
                            }
                            .into());
                        }
                    });
                }
            }
            let mut scoped = env.caps.caps.read().clone();
            for handle in granted {
                if !scoped.grant(handle.clone()) {
                    return Err(EngineError::CapabilityDenied {
                        cmd_name: "with caps".to_string(),
                        action: format!(
                            "cannot grant {handle}: the script's approved manifest does not include it"
                        ),
                        grant: None,
                        span: None,
                    }
                    .into());
                }
            }
            let mut scoped_env = env.clone();
            scoped_env.caps = crate::caps::Caps {
                caps: Arc::new(fshell_core::RwLock::new(scoped)),
                strict_mode_temp_count: env.caps.strict_mode_temp_count.clone(),
                audit_log: env.caps.audit_log.clone(),
                cap_prompt_tx: env.caps.cap_prompt_tx.clone(),
                cap_prompt_rx: env.caps.cap_prompt_rx.clone(),
            };
            match eval_publishing_block(body, &scoped_env, false).await? {
                Flow::Normal => {}
                flow => return Ok(flow),
            }
            Ok(Flow::Normal)
        }
        Stmt::ReactiveCell { name, pipeline } => {
            // Reject mutations unless in unsafe context
            if !unsafe_context {
                let contracts = pipeline
                    .stages
                    .iter()
                    .filter_map(|stage| {
                        if let PipelineStage::CommandCall { name, .. } = stage {
                            Some((name.clone(), env.builtin_contract(name)))
                        } else {
                            None
                        }
                    })
                    .collect();
                for stage in &pipeline.stages {
                    if !is_query_stage(stage, &contracts) {
                        let name = match stage {
                            PipelineStage::CommandCall { name, .. } => name.clone(),
                            _ => "unknown".to_string(),
                        };
                        return Err(EngineError::MutationNotAllowed {
                            message: format!(
                                "Mutation '{}' not allowed in reactive cell. Wrap in 'unsafe {{ ... }}' to allow.",
                                name
                            ),
                            span: None,
                        }.into());
                    }
                }
            }

            // Set up reactive watch channel
            let (tx, rx) = watch::channel(Arc::new(Vec::new()));
            {
                let mut cells = lock_reactive!(env.reactive.cells.write());
                cells.insert(name.clone(), rx);
                env.reactive
                    .has_cells
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }

            // Populate reactive pipelines
            {
                let mut pipes = env.reactive.pipelines.write();
                pipes.insert(name.clone(), fshell_core::source::pipeline(pipeline));
            }

            // The declaration completes with the cell's first value, so the
            // next statement reads a result rather than an empty placeholder.
            env.start_reactive_scheduler();
            let (ready, first) = tokio::sync::oneshot::channel();
            let registered = env
                .reactive
                .tx
                .send(ReactiveEvent::RegisterCell {
                    name: name.clone(),
                    pipeline: pipeline.clone(),
                    tx,
                    ready,
                })
                .await;
            if registered.is_ok()
                && let Ok(result) = first.await
            {
                result?;
            }

            Ok(Flow::Normal)
        }
        Stmt::Match { expr, arms } => {
            let val = eval_rhs!(expr, env);
            let mut matched = false;
            for arm in arms {
                let mut bindings: FxHashMap<String, Val> = FxHashMap::default();
                if match_pattern_into(&val, &arm.pattern, &mut bindings) {
                    // Bindings captured by the pattern are visible only to this
                    // arm's body.
                    let arm_env = if bindings.is_empty() {
                        env.clone()
                    } else {
                        env.push_scope(bindings.into_iter().collect())
                    };
                    match eval_publishing_block(&arm.body, &arm_env, false).await? {
                        Flow::Normal => {}
                        flow => return Ok(flow),
                    }
                    matched = true;
                    break;
                }
            }
            if !matched {
                return Err(EngineError::MatchNonExhaustive { span: None }.into());
            }
            Ok(Flow::Normal)
        }
        Stmt::Source { path, bash } => {
            let path_val = eval_rhs!(path, env);
            let Val::String(path_str) = path_val else {
                return Err(EngineError::TypeMismatch {
                    expected: "String".to_string(),
                    found: path_val.type_name().to_string(),
                    span: None,
                }
                .into());
            };
            source(&path_str, *bash, env).await
        }
        Stmt::While { condition, body } => {
            // A loop that runs no iteration completed successfully; an iteration
            // that runs publishes its own last statement's status.
            env.set_exit_code(0);
            let old_errexit = {
                let opts = env.options.read();
                opts.errexit
            };
            loop {
                if check_sigint(env) {
                    return Ok(Flow::Interrupted);
                }
                let cond_val = if let Some(res) = try_eval_sync(condition, env) {
                    res?
                } else {
                    if old_errexit {
                        let mut opts = env.options.write();
                        opts.errexit = false;
                    }
                    let cond_res = eval_expr_flow(condition, env).await;
                    if old_errexit {
                        let mut opts = env.options.write();
                        opts.errexit = true;
                    }
                    match cond_res? {
                        ExprOutcome::Value(v) => v,
                        other => return Ok(other.into_flow()),
                    }
                };
                if !val_to_bool(&cond_val)? {
                    break;
                }
                match eval_loop_body(body, env).await? {
                    Flow::Normal | Flow::Continue(_) => {
                        if check_sigint(env) {
                            return Ok(Flow::Interrupted);
                        }
                    }
                    Flow::Break(_) => return Ok(Flow::Normal),
                    flow => return Ok(flow),
                }
            }
            Ok(Flow::Normal)
        }
        // `for <var> in <iterable> { body }`
        Stmt::For { var, iter, body } => {
            // A loop that runs no iteration completed successfully.
            env.set_exit_code(0);
            let items = if let (Expr::Range(range), _) = strip_expr_spans(iter) {
                LoopItems::Range(range.iter())
            } else {
                match eval_rhs!(iter, env) {
                    Val::List(items) => LoopItems::Values(items.into_iter()),
                    Val::String(s) => LoopItems::Values(
                        s.chars()
                            .map(|c| Val::String(c.to_string()))
                            .collect::<Vec<_>>()
                            .into_iter(),
                    ),
                    other => {
                        return Err(EngineError::TypeMismatch {
                            expected: "List or String (iterable)".to_string(),
                            found: other.type_name().to_string(),
                            span: None,
                        }
                        .into());
                    }
                }
            };
            for item in items {
                if check_sigint(env) {
                    return Ok(Flow::Interrupted);
                }
                let loop_env = env.push_scope(crate::Frame::single(var, item));
                match eval_loop_body(body, &loop_env).await? {
                    Flow::Normal | Flow::Continue(_) => {
                        if check_sigint(env) {
                            return Ok(Flow::Interrupted);
                        }
                    }
                    Flow::Break(_) => break,
                    flow => return Ok(flow),
                }
            }
            Ok(Flow::Normal)
        }
        // Loop control-flow signals
        Stmt::Break => Ok(Flow::Break(None)),
        Stmt::Continue => Ok(Flow::Continue(None)),
        // Return signal
        Stmt::Return(expr) => {
            let val = eval_rhs!(expr, env);
            Ok(Flow::Return(val, None))
        }
        // Exit signal — propagates through all frames, only caught by REPL loop
        Stmt::Exit(expr) => {
            let code = if let Some(expr) = expr {
                let val = eval_rhs!(expr, env);
                requested_exit_status(&val)?
            } else {
                // A bare `exit` leaves with the last command's status.
                env.exit_code() as i32
            };
            env.set_exit_code(code as i64);
            Ok(Flow::Exit(code))
        }
        // On signal handler — registered via hook system
        Stmt::On { signal, handler } => {
            dispatch_on_signal(signal, handler, env).await?;
            Ok(Flow::Normal)
        }
        Stmt::Unsafe { body } => {
            match eval_publishing_block(body, env, true).await? {
                Flow::Normal => {}
                flow => return Ok(flow),
            }
            Ok(Flow::Normal)
        }
        Stmt::Every {
            duration,
            unit,
            body,
        } => {
            // Clamp to >= 1ms: `tokio::time::interval` panics on a zero period,
            // and saturate so a huge literal cannot overflow the multiplication.
            let millis = match unit {
                TimeUnit::Second => duration.saturating_mul(1000),
                TimeUnit::Minute => duration.saturating_mul(60_000),
                TimeUnit::Hour => duration.saturating_mul(3_600_000),
            }
            .max(1);

            let interval_duration = std::time::Duration::from_millis(millis);
            let mut interval = tokio::time::interval(interval_duration);
            // The first tick completes immediately; consume it so the first
            // body execution is not followed by an immediate second burst.
            interval.tick().await;
            let unit_label = match unit {
                TimeUnit::Second => "s",
                TimeUnit::Minute => "m",
                TimeUnit::Hour => "h",
            };

            loop {
                if check_sigint(env) {
                    return Ok(Flow::Interrupted);
                }

                // Header for each tick — makes the stream scannable and
                // distinguishes ticks when the underlying data hasn't changed.
                // Uses local time for human readability; falls back to UTC.
                let ts = chrono::Local::now().format("%H:%M:%S").to_string();
                // Use stderr for the header so that `every 5s { ps | @json }`
                // remains machine-readable on stdout.
                let header = format!("— every {}{} @ {} —", duration, unit_label, ts);
                if fshell_render::color_enabled(
                    env.options.read().error_color,
                    std::io::IsTerminal::is_terminal(&std::io::stderr()),
                ) {
                    eprintln!("\x1b[2m{header}\x1b[0m");
                } else {
                    eprintln!("{header}");
                }

                // The body is a loop body: its commands write their own
                // output and publish their status, `continue` waits for the
                // next tick and `break` ends the loop.
                match eval_loop_body(body, env).await? {
                    Flow::Normal | Flow::Continue(_) => {}
                    Flow::Break(_) => return Ok(Flow::Normal),
                    flow => return Ok(flow),
                }
                tokio::select! {
                    _ = interval.tick() => {}
                    () = env.wait_pipeline_cancelled() => {
                        check_sigint(env);
                        return Ok(Flow::Interrupted);
                    }
                }
            }
        }
        Stmt::ReactiveCellEvery {
            name,
            duration,
            unit,
            body,
        } => {
            // The first tick runs as part of the declaration, so the cell holds
            // a value as soon as it exists and a failing body fails it.
            env.start_reactive_scheduler();
            let first = every_tick(body, env).await?;
            let (tx, rx) = tokio::sync::watch::channel(Arc::new(first));
            {
                let mut cells = lock_reactive!(env.reactive.cells.write());
                cells.insert(name.clone(), rx);
                env.reactive
                    .has_cells
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }

            {
                let mut pipes = env.reactive.pipelines.write();
                pipes.insert(
                    name.clone(),
                    fshell_core::source::stmt(&Stmt::Every {
                        duration: *duration,
                        unit: *unit,
                        body: body.clone(),
                    }),
                );
            }

            let env_clone = env.clone();
            let name_clone = name.clone();
            let body_clone = body.clone();
            let duration_val = *duration;
            let unit_val = *unit;

            tokio::spawn(async move {
                // See the `every` statement: clamp to >= 1ms and saturate.
                let millis = match unit_val {
                    TimeUnit::Second => duration_val.saturating_mul(1000),
                    TimeUnit::Minute => duration_val.saturating_mul(60_000),
                    TimeUnit::Hour => duration_val.saturating_mul(3_600_000),
                }
                .max(1);

                let mut interval = tokio::time::interval(std::time::Duration::from_millis(millis));
                // The immediate first tick already ran in the declaration.
                interval.tick().await;
                loop {
                    if tx.receiver_count() == 0 {
                        break;
                    }
                    if env_clone.job_control.cancellation.load(Ordering::Acquire) {
                        break;
                    }

                    interval.tick().await;

                    match every_tick(&body_clone, &env_clone).await {
                        Ok(results) => {
                            let _ = tx.send(Arc::new(results));
                            let _ = env_clone
                                .reactive
                                .tx
                                .send(ReactiveEvent::TriggerCell(name_clone.clone()))
                                .await;
                        }
                        // A failed tick must not replace a valid snapshot with
                        // partial data. Keep polling so transient failures can
                        // recover, while making the diagnostic observable.
                        Err(error) => {
                            env_clone.record_diagnostic(&error);
                        }
                    }
                }
            });

            Ok(Flow::Normal)
        }
        // `sh { … }` is a command: its status is published like any other,
        // and `-e` applies to it as to any simple statement.
        Stmt::PosixBlock { body } => {
            let handler = crate::posix_handler()
                .ok_or_else(|| EngineError::from("sh { … }: the POSIX engine is not registered"))?;
            // Inside the block POSIX is the chosen engine, not a routing
            // outcome: `type` there must not offer commands only the native
            // engine can run.
            let mut block_env = env.clone();
            block_env.posix_explicit = true;
            let block = Arc::new(fshell_core::span::SourceFile::eval(body.as_str()));
            match handler(block, Vec::new(), block_env, false).await {
                Ok((code, _)) => {
                    env.set_exit_code(code as i64);
                    Ok(Flow::Normal)
                }
                Err(EngineError::Interrupted { .. }) => {
                    env.set_exit_code(130);
                    Ok(Flow::Interrupted)
                }
                Err(error) => Err(error.diagnostic()),
            }
        }
        Stmt::Background(stmt) => {
            let cmd_str = fshell_core::source::stmt(stmt);
            // The child runs the parsed statement natively: re-rendering it
            // as text for another engine would change what it means.
            let payload = crate::background::ChildPayload::native(std::slice::from_ref(stmt))?;
            if crate::background::spawn_background(&payload, &cmd_str, env).is_ok() {
                return Ok(Flow::Normal);
            }

            let stmt = stmt.clone();
            let env = env.begin_invocation();
            let job_id = env.job_control.add_task(&cmd_str);
            let mut env_for_task = env.clone();
            env_for_task.is_captured = true;
            tokio::spawn(async move {
                let result = Box::pin(eval_stmt(&stmt, &env_for_task, false)).await;
                let status = match result {
                    Ok(Flow::Exit(code)) => code,
                    Ok(_) => 0,
                    Err(diag) => {
                        // The job's notification point is where its failure
                        // becomes visible and where `$last_error` records it.
                        env_for_task.report_diagnostic(&diag);
                        1
                    }
                };
                if let Some(crate::jobs::Change::Finished { job, status }) =
                    env_for_task.job_control.finish_task(job_id, status)
                {
                    crate::jobs::announce_finish(&env_for_task, &job, status);
                }
            });
            Ok(Flow::Normal)
        }
    };
    res.map(|flow| flow.located(span.as_ref()))
        .map_err(|err| with_diagnostic_span(err, span))
}

pub(crate) fn is_query_stage(
    stage: &PipelineStage,
    contracts: &FxHashMap<String, Option<&'static crate::command::Contract>>,
) -> bool {
    match stage {
        PipelineStage::CommandCall { name, .. } => {
            if name.starts_with('$') {
                return true;
            }
            contracts
                .get(name)
                .is_some_and(|contract| contract.is_some_and(|contract| contract.query))
        }
        PipelineStage::Filter { .. }
        | PipelineStage::Map { .. }
        | PipelineStage::Sort { .. }
        | PipelineStage::Mark { .. }
        | PipelineStage::Count
        | PipelineStage::Hash { .. }
        | PipelineStage::Limit { .. }
        | PipelineStage::BoundaryOperator { .. }
        | PipelineStage::Traverse { .. }
        | PipelineStage::Write { .. }
        | PipelineStage::Read { .. }
        | PipelineStage::Heredoc { .. }
        | PipelineStage::HereString { .. }
        | PipelineStage::FdRedirect { .. } => true,
    }
}

/// Convert a serde_json::Value (clean JSON) into a Val.
pub(crate) fn json_value_to_val(value: serde_json::Value) -> Val {
    value.into()
}

/// Convert a Val into its serde_json representation (used by boundary operators).
pub(crate) fn val_to_json_value(val: &Val) -> serde_json::Value {
    val.into()
}

/// Bounds how many boundary-operator tasks run at once.
///
/// The permit is owned rather than borrowed so a task can hold it across the
/// stream's whole lifetime; the semaphore is never closed, so acquiring one
/// cannot fail.
async fn boundary_permit() -> tokio::sync::OwnedSemaphorePermit {
    static PERMITS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    let permits = PERMITS.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(4)));
    permits
        .clone()
        .acquire_owned()
        .await
        .expect("boundary semaphore is never closed")
}

/// Report a boundary-stage failure the same way every operator does: mark the
/// stage failed and surface the message as a structured payload.
async fn report_decode_error(out_tx: &crate::PipeSender, env: &Env, message: String) {
    let diag = Diagnostic::engine(fshell_core::diagnostic::ErrorCode::PipelineError, message);
    env.record_stage_failure(diag.clone());
    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
}

pub(crate) fn run_boundary_operator<F, G, H>(
    current_rx: Option<Receiver<PipelinePayload>>,
    out_tx: crate::PipeSender,
    env: &Env,
    decode_str: F,
    decode_bytes: G,
    encode_val: H,
) where
    F: Fn(&str) -> Result<Val, String> + Send + 'static,
    G: Fn(&[u8]) -> Result<Val, String> + Send + 'static,
    H: Fn(Val) -> Result<PipelinePayload, String> + Send + 'static,
{
    let env = env.clone();

    tokio::spawn(async move {
        let _permit = boundary_permit().await;
        if let Some(mut rx) = current_rx {
            while let Some(payload) = rx.recv().await {
                let result = match payload {
                    PipelinePayload::Data(val_arc) => match (*val_arc).clone() {
                        Val::String(s) => match decode_str(&s) {
                            Ok(parsed) => PipelinePayload::Data(Arc::new(parsed)),
                            Err(e) => {
                                let diag = Diagnostic::engine(
                                    fshell_core::diagnostic::ErrorCode::PipelineError,
                                    e,
                                );
                                env.record_stage_failure(diag.clone());
                                PipelinePayload::diagnostic(diag)
                            }
                        },
                        Val::Blob(b) => match decode_bytes(&b) {
                            Ok(parsed) => PipelinePayload::Data(Arc::new(parsed)),
                            Err(e) => {
                                let diag = Diagnostic::engine(
                                    fshell_core::diagnostic::ErrorCode::PipelineError,
                                    e,
                                );
                                env.record_stage_failure(diag.clone());
                                PipelinePayload::diagnostic(diag)
                            }
                        },
                        other => match encode_val(other) {
                            Ok(p) => p,
                            Err(e) => {
                                let diag = Diagnostic::engine(
                                    fshell_core::diagnostic::ErrorCode::PipelineError,
                                    e,
                                );
                                env.record_stage_failure(diag.clone());
                                PipelinePayload::diagnostic(diag)
                            }
                        },
                    },
                    PipelinePayload::Bytes(b) => match decode_bytes(&b) {
                        Ok(parsed) => PipelinePayload::Data(Arc::new(parsed)),
                        Err(e) => {
                            let diag = Diagnostic::engine(
                                fshell_core::diagnostic::ErrorCode::PipelineError,
                                e,
                            );
                            env.record_stage_failure(diag.clone());
                            PipelinePayload::diagnostic(diag)
                        }
                    },
                    PipelinePayload::Control(control) => PipelinePayload::Control(control),
                };
                let _ = out_tx.send(result).await;
            }
        }
    });
}

/// Decode JSON input as whole documents rather than per-line fragments.
///
/// Raw process output reaches a boundary operator one line at a time, so a
/// pretty-printed document spans many payloads. Text is buffered until it
/// parses; complete values are emitted as soon as they are recognized, which
/// keeps line-delimited JSON streaming and lets a document end mid-stream. A
/// top-level array is spread into its elements, so `cat data.json | @json |
/// filter …` iterates records instead of handing one opaque list downstream.
///
/// Values that are not text are serialized, exactly like the other boundary
/// operators: `ps | filter cpu > 20.0 | @json` writes one object per line.
pub(crate) fn run_json_boundary(
    current_rx: Option<Receiver<PipelinePayload>>,
    out_tx: crate::PipeSender,
    env: &Env,
) {
    let env = env.clone();
    tokio::spawn(async move {
        let _permit = boundary_permit().await;
        let Some(mut rx) = current_rx else {
            return;
        };
        let mut decoder = crate::json::StreamDecoder::new();
        while let Some(payload) = rx.recv().await {
            match payload {
                PipelinePayload::Data(value) => match (*value).clone() {
                    Val::String(text) => {
                        if !feed_json(&mut decoder, &text, &out_tx, &env).await {
                            return;
                        }
                    }
                    Val::Blob(bytes) => match std::str::from_utf8(&bytes) {
                        Ok(text) => {
                            if !feed_json(&mut decoder, text, &out_tx, &env).await {
                                return;
                            }
                        }
                        Err(error) => {
                            report_decode_error(
                                &out_tx,
                                &env,
                                format!("JSON input is not valid UTF-8: {error}"),
                            )
                            .await;
                        }
                    },
                    other => match serde_json::to_string(&val_to_json_value(&other)) {
                        Ok(text) => {
                            let _ = out_tx
                                .send(PipelinePayload::Data(Arc::new(Val::String(text))))
                                .await;
                        }
                        Err(error) => {
                            report_decode_error(
                                &out_tx,
                                &env,
                                format!("JSON serialize error: {error}"),
                            )
                            .await;
                        }
                    },
                },
                PipelinePayload::Bytes(bytes) => match std::str::from_utf8(&bytes) {
                    Ok(text) => {
                        if !feed_json(&mut decoder, text, &out_tx, &env).await {
                            return;
                        }
                    }
                    Err(error) => {
                        report_decode_error(
                            &out_tx,
                            &env,
                            format!("JSON input is not valid UTF-8: {error}"),
                        )
                        .await;
                    }
                },
                PipelinePayload::Control(control) => {
                    let _ = out_tx.send(PipelinePayload::Control(control)).await;
                }
            }
        }
        if let Err(message) = decoder.finish() {
            report_decode_error(&out_tx, &env, message).await;
        }
    });
}

/// Push text into the decoder, forwarding completed values. Returns false
/// when the receiving stage is gone.
async fn feed_json(
    decoder: &mut crate::json::StreamDecoder,
    text: &str,
    out_tx: &crate::PipeSender,
    env: &Env,
) -> bool {
    match decoder.push(text) {
        Ok(values) => {
            for value in values {
                if !crate::json::send_value(value, out_tx).await {
                    return false;
                }
            }
            true
        }
        Err(message) => {
            report_decode_error(out_tx, env, message).await;
            true
        }
    }
}

/// Decode a stream whose text forms one document: text is accumulated and
/// parsed once the stream ends, because CSV and YAML records span lines.
///
/// Values that are not text are encoded immediately, exactly like the other
/// boundary operators (`ps | @csv` writes rows as they arrive).
pub(crate) fn run_document_boundary<D, E>(
    current_rx: Option<Receiver<PipelinePayload>>,
    out_tx: crate::PipeSender,
    env: &Env,
    decode: D,
    encode: E,
) where
    D: Fn(&str) -> Result<Vec<Val>, String> + Send + 'static,
    E: Fn(Val) -> Result<PipelinePayload, String> + Send + 'static,
{
    let env = env.clone();
    tokio::spawn(async move {
        let _permit = boundary_permit().await;
        let Some(mut rx) = current_rx else {
            return;
        };
        let mut buffer = String::new();
        while let Some(payload) = rx.recv().await {
            match payload {
                PipelinePayload::Data(value) => match (*value).clone() {
                    Val::String(text) => push_line(&mut buffer, &text),
                    Val::Blob(bytes) => match std::str::from_utf8(&bytes) {
                        Ok(text) => push_line(&mut buffer, text),
                        Err(error) => {
                            report_decode_error(
                                &out_tx,
                                &env,
                                format!("input is not valid UTF-8: {error}"),
                            )
                            .await;
                        }
                    },
                    other => match encode(other) {
                        Ok(encoded) => {
                            if out_tx.send(encoded).await.is_err() {
                                return;
                            }
                        }
                        Err(message) => report_decode_error(&out_tx, &env, message).await,
                    },
                },
                PipelinePayload::Bytes(bytes) => match std::str::from_utf8(&bytes) {
                    Ok(text) => push_line(&mut buffer, text),
                    Err(error) => {
                        report_decode_error(
                            &out_tx,
                            &env,
                            format!("input is not valid UTF-8: {error}"),
                        )
                        .await;
                    }
                },
                PipelinePayload::Control(control) => {
                    let _ = out_tx.send(PipelinePayload::Control(control)).await;
                }
            }
        }
        if buffer.trim().is_empty() {
            return;
        }
        match decode(&buffer) {
            Ok(values) => {
                for value in values {
                    if out_tx
                        .send(PipelinePayload::Data(Arc::new(value)))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            }
            Err(message) => report_decode_error(&out_tx, &env, message).await,
        }
    });
}

/// Append a chunk to a line-oriented buffer. The raw input path splits
/// process output into line payloads without their line breaks, so a newline
/// is restored between chunks that do not carry one.
fn push_line(buffer: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if !buffer.is_empty() && !buffer.ends_with('\n') {
        buffer.push('\n');
    }
    buffer.push_str(text);
}

/// Parse a complete YAML stream into its documents. A `---`-separated stream
/// yields one value per document, and a top-level sequence spreads into its
/// elements, matching `@json`.
pub(crate) fn decode_yaml_documents(input: &str) -> Result<Vec<Val>, String> {
    use serde::Deserialize;

    let mut values = Vec::new();
    for document in serde_yaml::Deserializer::from_str(input) {
        let value = serde_json::Value::deserialize(document)
            .map_err(|e| format!("YAML parse error: {e}"))?;
        match json_value_to_val(value) {
            Val::List(items) => values.extend(items),
            other => values.push(other),
        }
    }
    Ok(values)
}

/// Render a list of Val::Map items as an ASCII table fitted to the terminal.
pub(crate) fn render_table(items: &[Val]) -> String {
    use crate::table;

    if items.is_empty() {
        return "(no results)".to_string();
    }

    let mut seen: FxIndexMap<ustr::Ustr, ()> =
        FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    for item in items {
        if let Val::Map(map) = item {
            for key in map.keys() {
                seen.insert(*key, ());
            }
        }
    }
    let columns: Vec<String> = seen.into_keys().map(|k| table::cell_text(&k)).collect();

    if columns.is_empty() {
        return items
            .iter()
            .map(|v| v.to_text())
            .collect::<Vec<_>>()
            .join("\n");
    }

    // Prefer the terminal's own size (works in raw + kitty); 120 when there is
    // no terminal to measure.
    let term_width = fshell_tty::size()
        .ok()
        .filter(|&(columns, _)| columns >= 20)
        .or_else(fshell_tty::standard_stream_size)
        .map_or(0, |(columns, _)| usize::from(columns));
    let term_width = if term_width < 20 { 120 } else { term_width };

    let headers: Vec<usize> = columns.iter().map(|c| table::width(c)).collect();
    let mut natural = headers.clone();
    let mut rows: Vec<Vec<String>> = Vec::new();
    for item in items {
        if let Val::Map(map) = item {
            let row: Vec<String> = columns
                .iter()
                .map(|col| {
                    map.get(&ustr(col))
                        .map(|v| table::cell_text(&v.to_text()))
                        .unwrap_or_else(|| "—".to_string())
                })
                .collect();
            for (width, cell) in natural.iter_mut().zip(&row) {
                *width = (*width).max(table::width(cell));
            }
            rows.push(row);
        }
    }

    // Cells are joined by " | " and the line framed by "| " and " |".
    let widths = table::fit_columns(&natural, &headers, term_width.saturating_sub(4), 3);
    let dropped = widths.len() < columns.len();
    let line = |cells: &mut dyn Iterator<Item = &str>, marker: &str| {
        let mut out = String::from("|");
        for (cell, width) in cells.zip(&widths) {
            out.push(' ');
            out.push_str(&pad_truncate(cell, *width));
            out.push_str(" |");
        }
        if dropped {
            out.push(' ');
            out.push_str(marker);
            out.push_str(" |");
        }
        out.push('\n');
        out
    };

    let ellipsis = table::ELLIPSIS.to_string();
    let mut out = line(&mut columns.iter().map(String::as_str), &ellipsis);
    out.push('|');
    for w in &widths {
        out.push_str(&"-".repeat(w + 2));
        out.push('|');
    }
    if dropped {
        out.push_str("---|");
    }
    out.push('\n');
    for row in &rows {
        out.push_str(&line(&mut row.iter().map(String::as_str), &ellipsis));
    }
    out
}

/// `s` cut or padded to exactly `width` display columns.
pub(crate) fn pad_truncate(s: &str, width: usize) -> String {
    let cell = crate::table::truncate(s, width);
    let pad = width.saturating_sub(crate::table::width(&cell));
    format!("{cell}{}", " ".repeat(pad))
}

/// Render a list of Val::Map items as a horizontal bar chart.
pub(crate) fn render_bar_chart(items: &[Val]) -> String {
    if items.is_empty() {
        return "(no data)".to_string();
    }

    let mut data: Vec<(String, f64)> = Vec::new();
    for item in items {
        if let Val::Map(map) = item {
            let label = map.values().find_map(|v| match v {
                Val::String(s) => Some(s.clone()),
                _ => None,
            });
            let value = map.values().find_map(|v| match v {
                Val::Int(i) => Some(*i as f64),
                Val::Float(f) => Some(*f),
                _ => None,
            });
            if let (Some(lbl), Some(val)) = (label, value) {
                data.push((lbl, val));
            }
        }
    }

    if data.is_empty() {
        return "(no numeric data found)".to_string();
    }

    data.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    let term_width =
        fshell_tty::standard_stream_size().map_or(80, |(columns, _)| usize::from(columns));

    let max_label = data.iter().map(|(l, _)| l.len()).max().unwrap_or(0);
    let max_value = data.iter().map(|(_, v)| v).cloned().fold(0_f64, f64::max);

    let value_str_width = 10;
    let bar_area = term_width
        .saturating_sub(max_label + 3 + value_str_width)
        .max(10);

    let mut out = String::new();
    for (label, value) in &data {
        let bar_len = if max_value > 0.0 {
            ((value / max_value) * bar_area as f64).round() as usize
        } else {
            0
        };
        let bar: String = "█".repeat(bar_len);
        let fmt_val = format_value(*value);
        out.push_str(&format!(
            "{:<lbl$}  {}  {}\n",
            label,
            bar,
            fmt_val,
            lbl = max_label
        ));
    }

    out
}

pub(crate) fn format_value(v: f64) -> String {
    let abs_v = v.abs();
    if abs_v >= 1_000_000_000.0 {
        format!("{:>6.1} GB", v / 1_000_000_000.0)
    } else if abs_v >= 1_000_000.0 {
        format!("{:>6.1} MB", v / 1_000_000.0)
    } else if abs_v >= 1_000.0 {
        format!("{:>6.1} KB", v / 1_000.0)
    } else {
        format!("{:>7.0}  ", v)
    }
}

pub(crate) struct PathCache {
    pub(crate) path: String,
    pub(crate) executables: fshell_hash::FxHashMap<String, String>,
    last_updated: std::time::Instant,
}

/// One enumeration slot per normalized PATH string. A single slot starves
/// concurrent fills: a fill for PATH-B is dropped while PATH-A is cached, so
/// B's enumeration stays empty forever under alternation (and tests sharing
/// the process-global cache livelock the same way). Eight slots cover REPL +
/// scripts + tests with room to spare; eviction prefers expired entries.
pub(crate) const MAX_CACHED_PATHS: usize = 8;

pub(crate) static PATH_CACHE: std::sync::LazyLock<
    fshell_core::lock::RwLock<std::collections::HashMap<String, PathCache>>,
> = std::sync::LazyLock::new(|| fshell_core::lock::RwLock::new(std::collections::HashMap::new()));

pub(crate) const PATH_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

/// Invalidate the PATH cache (e.g. when a cached path turns out to be broken)
pub fn invalidate_path_cache() {
    PATH_CACHE.write().clear();
}

/// Resolve relative entries in a shell PATH against the shell's logical cwd.
///
/// The process cwd is shared by every `Env` in the process and therefore cannot
/// be used for command lookup. Empty entries retain the normal PATH meaning of
/// the current directory. An entirely empty PATH remains empty so callers can
/// distinguish it from a PATH containing an empty entry.
pub fn normalize_path_for_cwd(path: &str, cwd: &std::path::Path) -> String {
    if path.is_empty() {
        return String::new();
    }
    path.split(':')
        .map(|entry| {
            if entry.is_empty() {
                return cwd.to_string_lossy().into_owned();
            }
            let entry_path = std::path::Path::new(entry);
            if entry_path.is_absolute() {
                entry_path.to_string_lossy().into_owned()
            } else {
                cwd.join(entry_path).to_string_lossy().into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(":")
}

/// Executable check shared by the full scan and the direct probe so both
/// tiers classify files identically (regular-or-symlink plus exec bit;
/// broken symlinks excluded via the follow-metadata lookup).
#[cfg(unix)]
fn path_is_executable(path: &std::path::Path, is_symlink: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let meta = if is_symlink {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    };
    meta.is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn path_is_executable(path: &std::path::Path, is_symlink: bool) -> bool {
    if is_symlink { path.exists() } else { true }
}

/// Tier-1 exact resolution: probe `dir/name` in PATH order without reading
/// any directory listing. Costs ≤ N stats for N PATH dirs and is correct
/// regardless of cache state, so exact lookups never trigger a full scan.
/// Returns the full path of the first executable match.
///
/// Slash-containing names bypass PATH per POSIX; they keep the historical
/// answer (never found via PATH) so dispatch behavior is unchanged.
fn probe_command_in_path(name: &str, current_path: &str) -> Option<String> {
    if name.is_empty() || name.contains('/') {
        return None;
    }
    for dir in current_path.split(':') {
        if dir.is_empty() {
            continue;
        }
        let candidate = std::path::Path::new(dir).join(name);
        let file_type = match std::fs::symlink_metadata(&candidate) {
            Ok(meta) => meta.file_type(),
            Err(_) => continue,
        };
        if (file_type.is_file() || file_type.is_symlink())
            && path_is_executable(&candidate, file_type.is_symlink())
        {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

/// Fresh-cache read guard for `current_path`: same PATH string and inside the
/// TTL. One definition so every lookup tier agrees on what "fresh" means.
/// Read guards never block each other; only the pointer swap takes a writer.
fn fresh_cache_for(
    current_path: &str,
) -> Option<fshell_core::lock::MappedRwLockReadGuard<'static, PathCache>> {
    let guard = PATH_CACHE.read();
    if guard
        .get(current_path)
        .is_some_and(|c| c.last_updated.elapsed() < PATH_CACHE_TTL)
    {
        Some(fshell_core::lock::RwLockReadGuard::map(guard, |caches| {
            caches.get(current_path).expect("fresh cache checked above")
        }))
    } else {
        None
    }
}

/// Swap freshly built enumeration data into its own PATH slot. Slots are
/// keyed, so concurrent fills for different PATHs never clobber each other
/// (the single-slot predecessor starved them permanently). Eviction prefers
/// expired entries, else the stalest slot.
fn publish_enumeration(fresh: PathCache) {
    let mut cache_guard = PATH_CACHE.write();
    if cache_guard.len() >= MAX_CACHED_PATHS && !cache_guard.contains_key(&fresh.path) {
        cache_guard.retain(|_, cached| cached.last_updated.elapsed() < PATH_CACHE_TTL);
        if cache_guard.len() >= MAX_CACHED_PATHS
            && let Some(oldest) = cache_guard
                .iter()
                .min_by_key(|(_, cached)| cached.last_updated)
                .map(|(key, _)| key.clone())
        {
            cache_guard.remove(&oldest);
        }
    }
    cache_guard.insert(fresh.path.clone(), fresh);
}

/// Coalescing flag for background enumeration fills: at most one scan runs at
/// a time. Every lookup whose cache is unmet kicks; losing kicks are harmless
/// because the next lookup re-kicks while still unmet (self-healing by
/// construction, so no wakeup bookkeeping can lose a fill).
static FILL_IN_FLIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Fill guard: a panicking fill thread must not wedge the coalescing flag and
/// silently stop all future background fills.
struct FillGuard;

impl Drop for FillGuard {
    fn drop(&mut self) {
        FILL_IN_FLIGHT.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Build the full enumeration cache for `current_path` off the hot path.
/// Construction holds no lock; only the pointer swap does, so concurrent
/// lookups keep serving (probe tier or stale data) while a fill is in flight.
fn kick_background_fill(current_path: String) {
    if FILL_IN_FLIGHT.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let _guard = FillGuard;
        let build_start = std::time::Instant::now();
        let fresh = rebuild_path_cache(&current_path, build_start);
        publish_enumeration(fresh);
    });
}

/// Filesystem identity for PATH-dir dedupe: `/bin` and `/usr/bin` are usually
/// the same directory, and scanning both doubles the work for identical
/// listings. Shared by the scan and the watcher so both agree on which
/// strings alias. `None` when the identity is unknowable (missing dir,
/// non-Unix) — callers then proceed without deduping rather than risk
/// skipping a distinct directory.
#[cfg(unix)]
fn dir_identity(dir: &str) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn dir_identity(_dir: &str) -> Option<(u64, u64)> {
    None
}

pub(crate) fn rebuild_path_cache(current_path: &str, now: std::time::Instant) -> PathCache {
    if std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1") {
        eprintln!(
            "[cnf_debug] {}:{}: rebuild_path_cache path={:?} starting",
            file!(),
            line!(),
            current_path
        );
    }
    let mut executables = fshell_hash::FxHashMap::default();
    let mut dir_count = 0;
    let mut total_entries = 0;
    let mut deduped_dirs = 0;
    let mut seen_dirs: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
    for dir in current_path.split(':') {
        // Alias skip: same inode as an already-scanned dir contributes an
        // identical listing (`or_insert` keeps first wins anyway), so scanning
        // it again is pure I/O. A directory changed between the two reads
        // refreshes on the next fs-event/TTL cycle like any other change.
        if let Some(id) = dir_identity(dir)
            && !seen_dirs.insert(id)
        {
            deduped_dirs += 1;
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(dir) {
            dir_count += 1;
            for entry in entries.flatten() {
                total_entries += 1;
                // Use file_type() which can use d_type from readdir (no stat syscall)
                // rather than path.is_file() which always stats.
                // We accept regular files and symlinks, but skip broken symlinks
                // by verifying the symlink target exists via metadata().
                if entry
                    .file_type()
                    .is_ok_and(|t| t.is_file() || t.is_symlink())
                {
                    let file_name = entry.file_name().to_string_lossy().to_string();
                    let is_sym = entry.file_type().map(|t| t.is_symlink()).unwrap_or(false);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let meta_res = if is_sym {
                            std::fs::metadata(entry.path())
                        } else {
                            entry.metadata()
                        };
                        if let Ok(metadata) = meta_res
                            && metadata.permissions().mode() & 0o111 != 0
                        {
                            let full_path = entry.path().to_string_lossy().to_string();
                            executables.entry(file_name).or_insert(full_path);
                        }
                    }
                    #[cfg(not(unix))]
                    {
                        let exists = if is_sym { entry.path().exists() } else { true };
                        if exists {
                            let full_path = entry.path().to_string_lossy().to_string();
                            executables.entry(file_name).or_insert(full_path);
                        }
                    }
                }
            }
        }
    }
    let result = PathCache {
        path: current_path.to_string(),
        executables,
        last_updated: now,
    };
    if std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1") {
        let elapsed = now.elapsed().as_millis();
        eprintln!(
            "[cnf_debug] {}:{}: rebuild_path_cache done in {}ms, {} dirs, {} entries scanned, {} executables cached ({} alias dirs skipped)",
            file!(),
            line!(),
            elapsed,
            dir_count,
            total_entries,
            result.executables.len(),
            deduped_dirs
        );
    }
    result
}

/// What wakes the PATH watcher thread, which owns the only `notify` watcher:
/// directories to watch (lookups register the normalized PATH they used; the
/// thread dedupes, so repeat registrations are free), or a change in one
/// already watched. One channel for both, so a registration is acted on at
/// once rather than after the next filesystem event.
enum WatcherMessage {
    Watch(Vec<String>),
    Changed,
}

static WATCH_TX: std::sync::OnceLock<std::sync::mpsc::Sender<WatcherMessage>> =
    std::sync::OnceLock::new();

pub(crate) fn start_path_watcher() {
    use notify::EventKind;

    static WATCHER_STARTED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if WATCHER_STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }

    // Created and published before spawning: registrations can never be lost
    // to a thread-scheduling race between start and first note.
    let (tx, rx) = std::sync::mpsc::channel::<WatcherMessage>();
    WATCH_TX.set(tx.clone()).ok();

    std::thread::spawn(move || {
        let mut watcher =
            match notify::recommended_watcher(move |res: Result<notify::Event, notify::Error>| {
                if let Ok(event) = res {
                    match event.kind {
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) => {
                            let _ = tx.send(WatcherMessage::Changed);
                        }
                        _ => {}
                    }
                }
            }) {
                Ok(w) => w,
                Err(_) => return,
            };

        let mut watches = PathWatches::default();

        loop {
            match rx.recv_timeout(std::time::Duration::from_secs(30)) {
                Ok(WatcherMessage::Watch(dirs)) => {
                    watches.want(dirs);
                    watches.sync(&mut watcher);
                }
                Ok(WatcherMessage::Changed) => mark_path_cache_stale(),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // No periodic rebuild: fs events plus TTL expiry already
                    // drive freshness, and a timer-driven scan would inject a
                    // latency/CPU spike into long-lived sessions for no gain.
                    // Pick up directories created after they were named (a
                    // late `~/.local/bin`) and release deleted ones.
                    watches.sync(&mut watcher);
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });
}

/// Mark every PATH cache slot stale after a filesystem change.
///
/// The data is kept (stale-serve) and the next lookup refreshes in the
/// background; the watcher thread never scans. Over-invalidation is harmless:
/// events are rare and refresh is async.
pub(crate) fn mark_path_cache_stale() {
    let mut cache = PATH_CACHE.write();
    stale_path_cache_slots(&mut cache);
}

/// The invalidation itself: every slot becomes older than the TTL, so the next
/// lookup of each PATH revalidates it.
fn stale_path_cache_slots(cache: &mut std::collections::HashMap<String, PathCache>) {
    let now = std::time::Instant::now();
    for slot in cache.values_mut() {
        slot.last_updated = now - PATH_CACHE_TTL - std::time::Duration::from_secs(1);
    }
}

/// The PATH directories the watcher thread follows: `desired` is every
/// directory any PATH has named, one per filesystem identity; `watched` is what
/// the watcher holds. Only the difference is applied, as one batch, because the
/// FSEvents backend rebuilds its stream per change and keeps duplicate paths.
#[derive(Default)]
struct PathWatches {
    desired: std::collections::HashSet<String>,
    watched: std::collections::HashSet<String>,
    seen_ids: std::collections::HashSet<(u64, u64)>,
}

impl PathWatches {
    fn want(&mut self, dirs: Vec<String>) {
        for dir in dirs {
            if let Some(id) = dir_identity(&dir)
                && !self.seen_ids.insert(id)
            {
                continue;
            }
            self.desired.insert(dir);
        }
    }

    /// Watch desired directories that exist and release vanished ones.
    fn sync(&mut self, watcher: &mut impl notify::Watcher) {
        let is_dir = |dir: &String| std::path::Path::new(dir).is_dir();
        let vanished: Vec<String> = self
            .watched
            .iter()
            .filter(|d| !is_dir(d))
            .cloned()
            .collect();
        let missing: Vec<String> = self
            .desired
            .iter()
            .filter(|d| !self.watched.contains(*d) && is_dir(d))
            .cloned()
            .collect();
        if vanished.is_empty() && missing.is_empty() {
            return;
        }
        let mut paths = watcher.paths_mut();
        for dir in vanished {
            let _ = paths.remove(dir.as_ref());
            self.watched.remove(&dir);
        }
        for dir in missing {
            if paths
                .add(dir.as_ref(), notify::RecursiveMode::NonRecursive)
                .is_ok()
            {
                self.watched.insert(dir);
            }
        }
        let _ = paths.commit();
    }
}

/// Register shell-PATH directories with the watcher thread. Idempotent and
/// cheap (a Tab-rate channel send; the thread dedupes), so every lookup site
/// that normalizes a PATH calls it and mid-session `export PATH=...` stays
/// covered. Uses the shell's normalized PATH — never the process PATH, which
/// skews after login enrichment. A no-op until an interactive session has
/// started the watcher: one-shot processes rely on the TTL alone.
fn note_path_dirs(normalized_path: &str) {
    if let Some(tx) = WATCH_TX.get()
        && !normalized_path.is_empty()
    {
        let dirs: Vec<String> = normalized_path
            .split(':')
            .filter(|d| !d.is_empty())
            .map(|d| d.to_string())
            .collect();
        let _ = tx.send(WatcherMessage::Watch(dirs));
    }
}

/// Ensure the PATH subsystem is ready: the fs watcher is started and pointed
/// at the shell's current PATH so later enumeration fills stay fresh.
///
/// Interactive sessions only. The watcher is a long-lived thread whose
/// platform setup (FSEvents on macOS) must not overlap a one-shot process's
/// first child launch, and a process that exits after one command gains
/// nothing from it.
///
/// This deliberately performs NO synchronous scan. Exact command lookups use
/// the Tier-1 direct probe (µs, always correct cold), and enumeration
/// (`get_path_executables_at`) fills in the background while serving stale or
/// empty data, so no startup or input path ever blocks on an 8k-file scan.
/// Interactive sessions prefetch via [`prefetch_path_cache`]; one-shot
/// processes (`-c`, scripts) never scan at all unless they enumerate.
pub fn warmup_path_cache(env: Option<&crate::Env>) {
    start_path_watcher();
    // Point the watcher at the shell's PATH (post login-enrichment), not the
    // process PATH: the two skew, and watching the wrong set silently misses
    // installs into enriched-only dirs such as `~/.local/bin`.
    let current_path = env
        .and_then(|e| {
            let vars = Some(e.vars.read())?;
            if let Some(fshell_core::Val::String(s)) = vars.get("PATH") {
                if s.is_empty() { None } else { Some(s.clone()) }
            } else {
                None
            }
        })
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    if current_path.is_empty() {
        return;
    }
    let cwd = env
        .map(|e| e.cwd())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| std::path::PathBuf::from("/"));
    note_path_dirs(&normalize_path_for_cwd(&current_path, &cwd));
}

/// Kick a background enumeration fill for an explicit shell PATH. Returns
/// immediately; the fill publishes when done. Interactive startup calls this
/// so first Tab-completion is usually warm without stalling first paint.
pub fn prefetch_path_cache(env_path: Option<&str>, cwd: &std::path::Path) {
    let current_path = normalize_path_for_cwd(
        env_path
            .map(|p| p.to_string())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default()
            .as_str(),
        cwd,
    );
    if current_path.is_empty() {
        return;
    }
    note_path_dirs(&current_path);
    kick_background_fill(current_path);
}

/// Synchronous enumeration fill: build off-lock and publish. For tests and
/// one-shot tooling that must assert on cache contents deterministically.
/// Interactive paths must NOT call this — use the background fill behind
/// [`get_path_executables_at`] instead, so input never stalls on a scan.
pub fn refresh_path_cache_blocking(env_path: Option<&str>, cwd: &std::path::Path) {
    let current_path = normalize_path_for_cwd(
        env_path
            .map(|p| p.to_string())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default()
            .as_str(),
        cwd,
    );
    if current_path.is_empty() {
        return;
    }
    let build_start = std::time::Instant::now();
    publish_enumeration(rebuild_path_cache(&current_path, build_start));
}

pub fn is_external_command(name: &str, env_path: Option<&str>) -> bool {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
    is_external_command_at(name, env_path, &cwd)
}

/// Check command availability using an explicit logical cwd.
pub fn is_external_command_at(name: &str, env_path: Option<&str>, cwd: &std::path::Path) -> bool {
    let cnf_debug = std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1");
    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: is_external_command name={:?} env_path={:?} at {:?}",
            file!(),
            line!(),
            name,
            env_path,
            std::time::Instant::now()
        );
    }
    let current_path = normalize_path_for_cwd(
        env_path
            .map(|p| p.to_string())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default()
            .as_str(),
        cwd,
    );
    if current_path.is_empty() {
        return false;
    }

    if let Some(hit) = fresh_cache_for(&current_path) {
        return hit.executables.contains_key(name);
    }

    // Tier 1: exact probe — µs, always correct, never scans and never kicks
    // one. Exact lookups must not cause scans in any mode (in particular,
    // one-shot `-c`/script processes must never pay for enumeration).
    let found = probe_command_in_path(name, &current_path).is_some();
    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: is_external_command {} found={} via direct probe",
            file!(),
            line!(),
            name,
            found,
        );
    }
    found
}

/// Returns a snapshot of all executable names on PATH from the cache.
///
/// Never blocks on a scan: a fresh cache is served immediately, a stale one
/// is served while a background fill refreshes it, and a miss serves empty
/// while a background fill populates (callers — completion, DYM — already
/// tolerate absent data and re-query on the next keystroke). `env_path`
/// should be the shell's `$PATH` when available to avoid skew vs the OS
/// environment. Tests needing deterministic contents use
/// [`refresh_path_cache_blocking`].
pub fn get_path_executables(env_path: Option<&str>) -> Vec<String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
    get_path_executables_at(env_path, &cwd)
}

/// Return executable names from PATH resolved against an explicit logical cwd.
pub fn get_path_executables_at(env_path: Option<&str>, cwd: &std::path::Path) -> Vec<String> {
    let current_path = normalize_path_for_cwd(
        env_path
            .map(|p| p.to_string())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default()
            .as_str(),
        cwd,
    );
    if current_path.is_empty() {
        return Vec::new();
    }
    // Mid-session `export PATH=...` stays watched: registration is a cheap
    // channel send and the watcher thread dedupes.
    note_path_dirs(&current_path);
    if let Some(hit) = fresh_cache_for(&current_path) {
        return hit.executables.keys().cloned().collect();
    }
    // Unmet (absent or stale): serve stale data if the PATH still matches so
    // callers never observe a blank-then-full flicker on TTL expiry, and
    // refresh in the background either way.
    let stale: Vec<String> = PATH_CACHE
        .read()
        .get(current_path.as_str())
        .map(|cached| cached.executables.keys().cloned().collect())
        .unwrap_or_default();
    kick_background_fill(current_path);
    stale
}

/// Returns the resolved full path for a command name, using the PATH cache.
/// Returns None if the command is not found on PATH.
pub fn resolve_cached_command_path(name: &str, env_path: Option<&str>) -> Option<String> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("/"));
    resolve_cached_command_path_at(name, env_path, &cwd)
}

/// Resolve a command using PATH entries interpreted in an explicit logical cwd.
pub fn resolve_cached_command_path_at(
    name: &str,
    env_path: Option<&str>,
    cwd: &std::path::Path,
) -> Option<String> {
    let cnf_debug = std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1");
    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: resolve_cached_command_path name={:?} env_path={:?}",
            file!(),
            line!(),
            name,
            env_path
        );
    }
    let current_path = normalize_path_for_cwd(
        env_path
            .map(|p| p.to_string())
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default()
            .as_str(),
        cwd,
    );
    if current_path.is_empty() {
        return None;
    }

    // If cache exists and PATH matches and is still fresh, use it.
    if let Some(hit) = fresh_cache_for(&current_path) {
        let result = hit.executables.get(name).cloned();
        if cnf_debug {
            eprintln!(
                "[cnf_debug] {}:{}: resolve cache result={:?}",
                file!(),
                line!(),
                result
            );
        }
        return result;
    }

    // Tier 1: exact probe — µs, always correct, never scans and never kicks
    // one (see above: exact lookups must not cause scans in any mode).
    let result = probe_command_in_path(name, &current_path);
    if cnf_debug {
        eprintln!(
            "[cnf_debug] {}:{}: resolve via direct probe, result={:?}",
            file!(),
            line!(),
            result
        );
    }
    result
}

pub(crate) fn expand_alias_with_args(expansion: &str, args: &[Val]) -> String {
    if args.is_empty() {
        return expansion.to_string();
    }
    let mut result = expansion.to_string();
    if !result.ends_with(' ') {
        result.push(' ');
    }
    for (i, arg) in args.iter().enumerate() {
        if i > 0 {
            result.push(' ');
        }
        match arg {
            Val::String(s) => {
                if s.contains(' ') || s.contains('\t') || s.contains('"') || s.contains('\\') {
                    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
                    result.push_str(&format!("\"{}\"", escaped));
                } else {
                    result.push_str(s);
                }
            }
            Val::Int(i) => result.push_str(&i.to_string()),
            Val::Float(f) => result.push_str(&f.to_string()),
            Val::Bool(b) => result.push_str(&b.to_string()),
            Val::Null => result.push_str("null"),
            other => result.push_str(&serde_json::to_string(other).unwrap_or_default()),
        }
    }
    result
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;
    use fshell_core::ParamModifier;

    #[test]
    fn path_watches_apply_only_what_changed() {
        let root = tempfile::tempdir().expect("tempdir");
        let present = root.path().join("present");
        let late = root.path().join("late");
        std::fs::create_dir(&present).expect("mkdir");
        let text = |p: &std::path::Path| p.to_string_lossy().into_owned();
        // A polling watcher: the platform backend's stream setup can take
        // tens of seconds on a loaded machine, and this test is about which
        // paths the diff asks to watch, not how quickly the OS reports them.
        let mut watcher = notify::PollWatcher::new(
            |_| {},
            notify::Config::default().with_poll_interval(std::time::Duration::from_millis(50)),
        )
        .expect("poll watcher");
        let mut watches = PathWatches::default();

        watches.want(vec![text(&present), text(&present), text(&late)]);
        watches.sync(&mut watcher);
        assert_eq!(watches.watched, [text(&present)].into_iter().collect());
        assert_eq!(watches.desired.len(), 2);

        watches.sync(&mut watcher);
        assert_eq!(watches.watched.len(), 1);

        std::fs::create_dir(&late).expect("mkdir late");
        std::fs::remove_dir(&present).expect("rmdir");
        watches.sync(&mut watcher);
        assert_eq!(watches.watched, [text(&late)].into_iter().collect());

        std::fs::create_dir(&present).expect("mkdir again");
        watches.sync(&mut watcher);
        assert_eq!(watches.watched.len(), 2);
    }

    /// Tier-1 probe must classify exactly like the full scan: executables,
    /// non-executables, subdirectories, valid/broken symlinks, missing names
    /// and slash-containing names must agree between the two tiers.
    #[test]
    fn probe_agrees_with_scan() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).expect("mkdir");
        let exe = bin.join("mytool");
        std::fs::write(&exe, "#!/bin/sh\n").expect("write exe");
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let nonexec = bin.join("plain");
        std::fs::write(&nonexec, "x").expect("write plain");
        std::fs::set_permissions(&nonexec, std::fs::Permissions::from_mode(0o644))
            .expect("chmod plain");
        std::fs::create_dir(bin.join("subdir")).expect("mkdir subdir");
        symlink("mytool", bin.join("goodlink")).expect("symlink");
        symlink("nope-missing", bin.join("badlink")).expect("broken symlink");

        let path = bin.to_string_lossy().to_string();
        let scan = rebuild_path_cache(&path, std::time::Instant::now());
        for name in [
            "mytool", "goodlink", "plain", "subdir", "badlink", "missing",
        ] {
            let via_scan = scan.executables.get(name).cloned();
            let via_probe = probe_command_in_path(name, &path);
            assert_eq!(via_probe, via_scan, "tier mismatch for {name:?}");
        }
        assert!(probe_command_in_path("a/b", &path).is_none());
        assert!(probe_command_in_path("", &path).is_none());
        // First PATH entry wins in both tiers.
        let bin2 = dir.path().join("bin2");
        std::fs::create_dir(&bin2).expect("mkdir bin2");
        let shadow = bin2.join("mytool");
        std::fs::write(&shadow, "#!/bin/sh\n").expect("write shadow");
        std::fs::set_permissions(&shadow, std::fs::Permissions::from_mode(0o755))
            .expect("chmod shadow");
        let both = format!("{}:{}", bin.to_string_lossy(), bin2.to_string_lossy());
        let scan2 = rebuild_path_cache(&both, std::time::Instant::now());
        assert_eq!(
            probe_command_in_path("mytool", &both),
            scan2.executables.get("mytool").cloned()
        );
        assert!(
            probe_command_in_path("mytool", &both)
                .expect("probe")
                .starts_with(bin.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn background_fill_populates_cache_without_blocking() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("fillprobe");
        std::fs::write(&exe, "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let path = dir.path().to_string_lossy().to_string();

        crate::invalidate_path_cache();
        // Miss serves empty immediately (caller never blocks on the scan)...
        assert!(crate::get_path_executables(Some(&path)).is_empty());
        // ...and the kicked background fill publishes shortly after.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let listed = crate::get_path_executables(Some(&path));
            if listed.contains(&"fillprobe".to_string()) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "background fill did not publish within 5s"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        crate::invalidate_path_cache();
    }

    #[test]
    fn a_filesystem_event_marks_every_path_cache_slot_stale() {
        // The map is local: the process-wide cache is shared by every test in
        // this binary, so a test of the invalidation must not race the lookups
        // other tests are running against it.
        let mut cache = std::collections::HashMap::new();
        cache.insert(
            "/a".to_string(),
            PathCache {
                path: "/a".to_string(),
                executables: fshell_hash::FxHashMap::default(),
                last_updated: std::time::Instant::now(),
            },
        );
        assert!(cache["/a"].last_updated.elapsed() < PATH_CACHE_TTL);
        stale_path_cache_slots(&mut cache);
        assert!(
            cache["/a"].last_updated.elapsed() >= PATH_CACHE_TTL,
            "a change must leave every slot stale for the next lookup"
        );
    }

    #[test]
    fn dir_identity_spots_aliases() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("mkdir");
        std::os::unix::fs::symlink(&real, dir.path().join("alias")).expect("symlink");
        let other = dir.path().join("other");
        std::fs::create_dir(&other).expect("mkdir other");

        let a = super::dir_identity(real.to_str().unwrap()).expect("real has identity");
        let b = super::dir_identity(dir.path().join("alias").to_str().unwrap())
            .expect("alias has identity");
        assert_eq!(a, b, "symlinked dirs share identity");
        assert_ne!(
            a,
            super::dir_identity(other.to_str().unwrap()).expect("other has identity")
        );
        assert!(super::dir_identity(dir.path().join("missing").to_str().unwrap()).is_none());

        // The scan through an aliased PATH still resolves first-entry-wins.
        use std::os::unix::fs::PermissionsExt;
        let exe = real.join("tool");
        std::fs::write(&exe, "#!/bin/sh\n").expect("write");
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        let aliased = format!(
            "{}:{}",
            real.to_string_lossy(),
            dir.path().join("alias").to_string_lossy()
        );
        let scan = super::rebuild_path_cache(&aliased, std::time::Instant::now());
        assert!(scan.executables.contains_key("tool"));
        assert_eq!(
            super::probe_command_in_path("tool", &aliased),
            scan.executables.get("tool").cloned()
        );
    }

    #[test]
    fn substring_saturates_instead_of_overflowing() {
        let long = ParamModifier::Substring {
            offset: 1,
            length: Some(u64::MAX),
        };
        assert_eq!(
            apply_pure_modifier("hello", &long).unwrap().unwrap(),
            Val::String("ello".to_string())
        );
        let two = ParamModifier::Substring {
            offset: 1,
            length: Some(2),
        };
        assert_eq!(
            apply_pure_modifier("hello", &two).unwrap().unwrap(),
            Val::String("el".to_string())
        );
    }
}
