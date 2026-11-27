// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::Flow;
use crate::eval::{
    decode_yaml_documents, json_value_to_val, run_document_boundary, stmt_label, val_to_json_value,
};
use crate::{
    CapAction, ControlPayload, EngineError, Env, ExprOutcome, LocalScope, PendingSuggestion,
    PipeSender, PipeStream, PipelinePayload, StderrPayload, SuggestionMode, cmp_vals, eval_expr,
    eval_expr_flow, eval_stmt, expand_alias_with_args, get_suggested_command,
    pipeline_channel_size, render_bar_chart, render_table, run_boundary_operator,
    table_width_bound,
};
use fshell_core::diagnostic::Diagnostic;
use fshell_core::lock::{Mutex, RwLock};
use fshell_core::{
    Expr, Parser, Pipeline, PipelineStage, SerializationFormat, Stmt, StringPart, TypeConstraint,
    Val,
};
use fxhash::FxHashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;
use ustr::ustr;

/// Expand a command's argument words into its argument values: each word is
/// evaluated, then globs and brace expansions apply where its quoting allows.
/// Expand a command's words into its arguments. A word that fails to expand
/// is reported at the command it belongs to.
pub(crate) async fn expand_command_args(args: &[Expr], env: &Env) -> Result<Vec<Val>, Diagnostic> {
    expand_words(args, env)
        .await
        .map_err(|diag| crate::eval::with_diagnostic_span(diag, env.stage_span.clone()))
}

async fn expand_words(args: &[Expr], env: &Env) -> Result<Vec<Val>, Diagnostic> {
    let mut evaluated_args = Vec::with_capacity(args.len());
    // Source quoting per argument, kept beside the values rather than inside
    // them: quoting describes the word, not the value, so it has no place on
    // `Val`. `None` marks an argument with no source word of its own.
    let mut word_origins: Vec<Option<crate::word::ExpandedWord>> = Vec::with_capacity(args.len());
    for arg in args {
        if let Expr::String(parts) = arg.unpack() {
            let word = crate::eval::eval_word(parts, env).await?;
            evaluated_args.push(Val::String(word.text()));
            word_origins.push(Some(word));
        } else {
            evaluated_args.push(eval_expr(arg, env).await?);
            word_origins.push(None);
        }
    }
    let has_glob_or_braces = evaluated_args.iter().any(|arg| {
        matches!(arg, Val::String(s)
            if s.contains('*') || s.contains('?') || s.contains('{') || s.contains('}') || s.contains(".."))
    });
    if evaluated_args.is_empty() {
        Ok(evaluated_args)
    } else if has_glob_or_braces {
        // Matching walks the filesystem, so it runs off the async workers.
        let env = env.clone();
        tokio::task::spawn_blocking(move || {
            crate::glob::expand_args_with_words(evaluated_args, &word_origins, &env)
        })
        .await
        .map_err(|e| EngineError::PipelineError {
            message: format!("Glob expansion task failed: {e}"),
            span: None,
        })?
        .map_err(|e| EngineError::from(e).diagnostic())
    } else {
        crate::glob::expand_args_with_words(evaluated_args, &word_origins, env)
            .map_err(|e| EngineError::from(e).diagnostic())
    }
}

/// The expansion of the alias `name`, when dispatch would expand it: an alias
/// that shadows a builtin or a function does not.
fn expandable_alias(env: &Env, name: &str) -> Option<String> {
    if env.prompt.alias_suppressed.load(Ordering::Relaxed) {
        return None;
    }
    let expansion = env.get_alias(name)?;
    if env.get_builtin(name).is_some() || function_exists(env, name) {
        return None;
    }
    Some(expansion)
}

/// One alias expansion to run as a pipeline stage.
struct AliasStage {
    name: String,
    expansion: String,
    extra_args: Vec<Val>,
    env: Env,
    out_tx: PipeSender,
    input: Option<PipeStream>,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
}

/// Clears the alias-expansion suppression when the expansion ends, however it
/// ends: a parse or evaluation error must not disable aliases for the session.
struct AliasSuppressed(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for AliasSuppressed {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Run an alias expansion as one pipeline stage: the expansion re-parses and
/// evaluates in the caller's environment, forwarding the stage's input to its
/// first command and its output to the rest of the pipeline.
async fn run_alias_stage(stage: AliasStage) {
    let AliasStage {
        name,
        expansion,
        extra_args,
        env,
        out_tx,
        input,
        cancel_tx,
        cancel_rx,
    } = stage;
    if *cancel_rx.borrow() {
        return;
    }
    // Suppress alias expansion during recursive eval to prevent infinite recursion.
    env.prompt.alias_suppressed.store(true, Ordering::Relaxed);
    let _suppressed = AliasSuppressed(env.prompt.alias_suppressed.clone());
    let full_src = expand_alias_with_args(&expansion, &extra_args);
    // Forward piped input by executing the expansion in the same pipeline
    // executor used by the outer command. The first pipeline statement
    // consumes the receiver; later statements in a multi-statement alias have
    // no implicit stdin.
    let mut alias_input = input;
    let mut parser = fshell_core::Parser::new(&full_src).with_source(std::sync::Arc::new(
        fshell_core::span::SourceFile::alias(&name, full_src.as_str()),
    ));
    let stmts = match parser.parse_statements() {
        Ok(s) => s,
        Err(e) => {
            let _ = out_tx
                .send(PipelinePayload::diagnostic(Diagnostic::engine(
                    fshell_core::diagnostic::ErrorCode::PipelineError,
                    format!("alias '{name}' expansion error: {e}"),
                )))
                .await;
            return;
        }
    };
    for stmt in stmts {
        if let Stmt::Expr(expr) = stmt.unpack() {
            match expr.unpack() {
                Expr::Pipeline(pipeline) | Expr::InlinePipeline(pipeline) => {
                    let handle = tokio::spawn(execute_pipeline_owned_with_input_and_cancellation(
                        pipeline.clone(),
                        env.clone(),
                        out_tx.clone(),
                        alias_input.take(),
                        cancel_tx.clone(),
                        cancel_rx.clone(),
                    ));
                    match handle.await {
                        Ok(Ok(())) => {}
                        Ok(Err(error)) => {
                            let _ = out_tx.send(PipelinePayload::diagnostic(error)).await;
                            return;
                        }
                        Err(join_error) => {
                            let _ = out_tx
                                .send(PipelinePayload::diagnostic(Diagnostic::engine(
                                    fshell_core::diagnostic::ErrorCode::PipelineError,
                                    format!("alias '{name}' pipeline task failed: {join_error}"),
                                )))
                                .await;
                            return;
                        }
                    }
                }
                _ => match eval_expr(expr, &env).await {
                    Ok(Val::List(items)) => {
                        for item in items {
                            if out_tx
                                .send(PipelinePayload::Data(Arc::new(item)))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                    Ok(other) if other != Val::Null => {
                        let _ = out_tx.send(PipelinePayload::Data(Arc::new(other))).await;
                    }
                    Err(e) => {
                        let _ = out_tx.send(PipelinePayload::diagnostic(e)).await;
                        return;
                    }
                    _ => {}
                },
            }
        } else {
            if let Err(e) = eval_stmt(&stmt, &env, false).await {
                let _ = out_tx.send(PipelinePayload::diagnostic(e)).await;
                return;
            }
        }
    }
    drop(cancel_tx);
}

/// The names a record expression reads, each with its interned field key.
fn record_names(expr: &Expr) -> Vec<(String, ustr::Ustr)> {
    referenced_idents(expr)
        .into_iter()
        .map(|name| {
            let key = ustr(&name);
            (name, key)
        })
        .collect()
}

/// A scope frame binding the fields of `record` that an expression names.
fn record_frame(record: &crate::row::Record, names: &[(String, ustr::Ustr)]) -> crate::Frame {
    let mut frame = crate::Frame::with_capacity(names.len());
    for (name, key) in names {
        if let Some(val) = record.get(key) {
            frame.bind(name, val.clone());
        }
    }
    frame
}

/// The stages that only transform what flows into them. With no producer
/// before them they read the shell's standard input, as a command would.
fn consumes_records(stage: &PipelineStage) -> bool {
    matches!(
        stage,
        PipelineStage::Filter { .. }
            | PipelineStage::Map { .. }
            | PipelineStage::Sort { .. }
            | PipelineStage::Mark { .. }
            | PipelineStage::Count
            | PipelineStage::Limit { .. }
            | PipelineStage::BoundaryOperator { .. }
            | PipelineStage::Traverse { .. }
    )
}

/// The column a `map` projection produces: the name it reads, or its
/// position for a computed value.
pub(crate) fn projection_column(projection: &Expr, index: usize) -> String {
    match projection.unpack() {
        Expr::Variable(name) | Expr::Ident(name) => name.clone(),
        Expr::MemberAccess { member, .. } => member.clone(),
        _ => format!("col_{index}"),
    }
}

fn function_exists(env: &Env, name: &str) -> bool {
    env.fns.read().contains_key(name) || env.posix_fns.read().contains_key(name)
}

/// Whether `name` is something dispatch would run, in the order dispatch looks
/// it up, so a word the shell cannot run is the only one reported missing.
fn resolves_to_command(env: &Env, name: &str) -> bool {
    // A path that exists but is not executable still reaches the exec attempt,
    // which says why it failed. A bare word is never a file in the working
    // directory: only `PATH` decides those.
    !matches!(
        crate::line::command_kind(name, env),
        crate::line::CommandKind::Missing
    ) || (name.contains('/') && env.resolve_path(name).exists())
}

/// The command a confirmation would run, with each word quoted so the line
/// reads back as the same words it was built from.
pub fn quoted_command_line(name: &str, args: &[String]) -> String {
    std::iter::once(name)
        .chain(args.iter().map(String::as_str))
        .map(|word| {
            if !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "_./-:,+@%^".contains(c))
            {
                word.to_string()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Build the per-record local scope for `filter`/`map`, chained onto the
/// enclosing local scope so function parameters and outer bindings stay visible
/// while the record fields shadow them.
fn record_scope(frame: crate::Frame, parent: Option<&Arc<LocalScope>>) -> Arc<LocalScope> {
    match parent {
        Some(parent) => Arc::new(LocalScope::child(frame, parent.clone())),
        None => Arc::new(LocalScope::new(frame)),
    }
}

/// Boundary conversion used by stage handlers: raw bytes become one String Val
/// per non-empty line (a payload with no newline stays whole) to preserve
/// streaming semantics.
async fn forward_bytes_as_lines(tx: &PipeSender, b: &[u8]) {
    let text = String::from_utf8_lossy(b).into_owned();
    if text.contains('\n') {
        for line in text.lines() {
            if !line.is_empty() {
                let _ = tx
                    .send(PipelinePayload::Data(Arc::new(Val::String(
                        line.to_string(),
                    ))))
                    .await;
            }
        }
    } else {
        let _ = tx
            .send(PipelinePayload::Data(Arc::new(Val::String(text))))
            .await;
    }
}

/// Bytes on their way to a records stage, split into the values the edge makes
/// of them. A line is the unit, so a payload boundary never changes a record.
#[derive(Default)]
struct LineDecoder {
    partial: Vec<u8>,
}

impl LineDecoder {
    /// The values of every complete line in `bytes`, keeping the unfinished
    /// tail for the next payload.
    fn push(&mut self, bytes: &[u8], json: bool) -> Vec<Val> {
        self.partial.extend_from_slice(bytes);
        let mut values = Vec::new();
        let mut start = 0;
        while let Some(end) = self.partial[start..].iter().position(|&b| b == b'\n') {
            let line_end = start + end;
            values.push(decode_line(&self.partial[start..line_end], json, true));
            start = line_end + 1;
        }
        self.partial.drain(..start);
        values
    }

    /// The last line when it carries no newline of its own.
    fn finish(&mut self, json: bool) -> Option<Val> {
        let line = std::mem::take(&mut self.partial);
        (!line.is_empty()).then(|| decode_line(&line, json, false))
    }
}

/// One line of a byte stream as the value it holds: JSON when the line is a
/// JSON object or array and `json_auto_parse` admits it, a `Blob` when the
/// bytes are not UTF-8, and the text itself otherwise. A line's own `\r`
/// belongs to a CRLF ending, not to the value.
fn decode_line(line: &[u8], json: bool, terminated: bool) -> Val {
    let Ok(text) = std::str::from_utf8(line) else {
        // Bytes a reader cannot read as text keep their terminator: a Blob is
        // written back verbatim, so without it two lines would merge.
        let mut blob = line.to_vec();
        if terminated {
            blob.push(b'\n');
        }
        return Val::Blob(blob);
    };
    let text = text.strip_suffix('\r').unwrap_or(text);
    let trimmed = text.trim();
    if json
        && ((trimmed.starts_with('{') && trimmed.ends_with('}'))
            || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed)
    {
        return json_value_to_val(value);
    }
    Val::String(text.to_string())
}

/// The input a stage's contract requires, converted at the edge into it.
///
/// This is the only place the two representations meet: a stage that reads
/// records receives values decoded from the bytes it was fed, a stage that
/// reads bytes receives values encoded, and a pass-through stage keeps the
/// representation it was given. The choice belongs to the consumer; the
/// producer only writes what it writes.
fn adapt_input(rx: PipeStream, want: crate::InputPreference, env: &Env) -> PipeStream {
    use crate::InputPreference;
    if want == InputPreference::Either {
        return rx;
    }
    let json = env.options.read().json_auto_parse;
    let (tx, out) = crate::pipe_channel(pipeline_channel_size(env));
    let mut rx = rx;
    let inner = env.clone();
    tokio::spawn(async move {
        let mut lines = LineDecoder::default();
        while let Some(payload) = rx.recv().await {
            let sending = match (want, payload) {
                (InputPreference::Records, PipelinePayload::Bytes(bytes)) => {
                    for value in lines.push(&bytes, json) {
                        if crate::send_with_backpressure(
                            &inner,
                            &tx,
                            PipelinePayload::Data(Arc::new(value)),
                        )
                        .await
                        .is_err()
                        {
                            return;
                        }
                    }
                    continue;
                }
                (InputPreference::Bytes, PipelinePayload::Data(value)) => {
                    PipelinePayload::Bytes(crate::record_bytes(&value))
                }
                (_, payload) => payload,
            };
            if crate::send_with_backpressure(&inner, &tx, sending)
                .await
                .is_err()
            {
                return;
            }
        }
        if want == InputPreference::Records
            && let Some(value) = lines.finish(json)
        {
            let _ =
                crate::send_with_backpressure(&inner, &tx, PipelinePayload::Data(Arc::new(value)))
                    .await;
        }
    });
    out
}

/// One piece of a captured pipeline's output.
enum CapturedOutput {
    /// A structured value from a builtin or pipeline stage.
    Value(Val),
    /// Bytes an external stage wrote, exactly as they left the process.
    Bytes(bytes::Bytes),
}

async fn capture_pipeline_output(
    pipeline: &Pipeline,
    env: &Env,
) -> Result<Vec<CapturedOutput>, Diagnostic> {
    let (tx, mut rx) = crate::pipe_channel(pipeline_channel_size(env));
    let mut env_clone = env.clone();
    env_clone.is_captured = true;
    // The nested pipeline gets its own ledger, installed on the clone it runs
    // on, so its stages never touch the enclosing pipeline's slots.
    let outcomes = crate::execution::PipelineOutcomes::new();
    env_clone.attach_stage(outcomes.clone(), crate::execution::Slot::Boundary);
    // A command substitution is a separate, captured execution tree. It must
    // not join the surrounding foreground pipeline's process group or count
    // toward that pipeline's launch barrier. Inheriting the context lets a
    // short-lived command substitution become the group leader, so a later
    // outer stage can fail to join its now-empty process group (EPERM).
    env_clone.pipeline_job = None;
    let pipeline_clone = pipeline.clone();
    let tx_err = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = execute_pipeline(&pipeline_clone, &env_clone, tx).await {
            let _ = tx_err.send(PipelinePayload::diagnostic(e)).await;
        }
    });
    let mut results = Vec::new();
    while let Some(payload) = rx.recv().await {
        if env.pipeline_cancelled() {
            break;
        }
        match payload {
            PipelinePayload::Data(v) => results.push(CapturedOutput::Value((*v).clone())),
            PipelinePayload::Bytes(b) => results.push(CapturedOutput::Bytes(b)),
            PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Bytes(bytes))) => {
                crate::write_stderr_bytes(&bytes);
            }
            PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Text(text))) => {
                crate::write_stderr_stream(&text);
            }
            PipelinePayload::Control(ControlPayload::Diagnostic(diag)) => {
                crate::render_stage_diag(env, &diag);
                // An engine-level error still unwinds the expansion, so a failure
                // inside a substitution is not quietly swallowed.
                if let Some(crate::PipelineFailure::Hard(diag)) = crate::classify_diag(&diag, env) {
                    return Err(diag);
                }
            }
        }
    }
    // A command substitution's status belongs to the command being expanded, so
    // it is recorded for the enclosing stage rather than committed: `$?` keeps
    // reporting the enclosing statement's last completed command until that
    // statement finishes.
    let nested = crate::pipeline_finalize(&outcomes, Vec::new(), env.options.read().pipefail);
    env.record_stage_status(nested.exit_code);
    env.execution.record_substitution_status(nested.exit_code);
    Ok(results)
}

pub async fn collect_pipeline(pipeline: &Pipeline, env: &Env) -> Result<Vec<Val>, Diagnostic> {
    Ok(capture_pipeline_output(pipeline, env)
        .await?
        .into_iter()
        .map(|output| match output {
            CapturedOutput::Value(value) => value,
            CapturedOutput::Bytes(bytes) => {
                Val::String(String::from_utf8_lossy(&bytes).into_owned())
            }
        })
        .collect())
}

/// The pipeline's output exactly as it would leave the shell: an external
/// stage's bytes untouched, a value rendered as stdout renders it. A process
/// substitution writes this to the path it hands its command.
pub async fn collect_pipeline_bytes(pipeline: &Pipeline, env: &Env) -> Result<Vec<u8>, Diagnostic> {
    let mut bytes = Vec::new();
    for output in capture_pipeline_output(pipeline, env).await? {
        match output {
            CapturedOutput::Bytes(chunk) => bytes.extend_from_slice(&chunk),
            CapturedOutput::Value(value) => crate::eval::append_val_stdout(&value, &mut bytes),
        }
    }
    Ok(bytes)
}

/// Spawn a pipeline and return a receiver that streams results as they arrive.
pub fn spawn_pipeline_stream(pipeline: &Pipeline, env: &Env) -> PipeStream {
    let (tx, rx) = crate::pipe_channel(pipeline_channel_size(env));
    let env_clone = env.clone();
    let pipeline_clone = pipeline.clone();
    let tx_err = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = execute_pipeline(&pipeline_clone, &env_clone, tx).await {
            let _ = tx_err.send(PipelinePayload::diagnostic(e)).await;
        }
    });
    rx
}

/// Check that a Val satisfies the given type constraint.
/// Returns Ok(()) if it does, Err with a message if not.
pub(crate) fn check_type_constraint(
    val: &Val,
    constraint: &TypeConstraint,
) -> Result<(), Diagnostic> {
    use ustr::ustr;
    let mismatch = |message: String| {
        Diagnostic::from(EngineError::TypeConstraint {
            message,
            span: None,
        })
    };
    match (val, constraint) {
        (_, TypeConstraint::Any) => Ok(()),
        (Val::Null, _) => Ok(()), // null satisfies any constraint
        (val, TypeConstraint::Primitive(name)) => {
            if name.to_lowercase() == val.type_name().to_lowercase() {
                Ok(())
            } else {
                Err(mismatch(format!(
                    "expected `{name}`, found `{}`",
                    val.type_name()
                )))
            }
        }
        (Val::Map(m), TypeConstraint::Structural { fields, rest, .. }) => {
            for (key, expected_type) in fields {
                match m.get(&ustr(key)) {
                    Some(v) => check_type_constraint(v, expected_type)?,
                    None => {
                        return Err(mismatch(format!("missing field `{key}`")));
                    }
                }
            }
            // Check for unexpected fields if `rest` is false
            if !*rest {
                for key in m.keys() {
                    if !fields.iter().any(|(k, _)| k == key.as_str()) {
                        return Err(mismatch(format!("unexpected field `{key}`")));
                    }
                }
            }
            Ok(())
        }
        _ => Err(mismatch(format!(
            "expected a `Map` with the declared fields, found `{}`",
            val.type_name()
        ))),
    }
}

/// Extract referenced identifier names from an expression tree.
/// Used to minimize local variable clones in filter/map pipeline stages.
/// Whether `name` means something in a record stage's enclosing scope, so a
/// record without that field does not fail a `filter` reading it.
pub(crate) fn binds_outside_record(env: &Env, name: &str) -> bool {
    env.local_vars
        .as_ref()
        .is_some_and(|locals| locals.contains(name))
        || env.vars.read().contains_key(name)
}

pub(crate) fn referenced_idents(expr: &Expr) -> FxHashSet<String> {
    let mut idents = FxHashSet::default();
    collect_expr_idents(expr, &mut idents);
    idents
}

fn collect_expr_idents(expr: &Expr, idents: &mut FxHashSet<String>) {
    match expr {
        Expr::Ident(name) | Expr::Variable(name) => {
            idents.insert(name.clone());
        }
        Expr::String(parts) => {
            for part in parts {
                if let StringPart::Expr { expr, .. } = part {
                    collect_expr_idents(expr, idents);
                }
            }
        }
        Expr::BinaryOp { lhs, rhs, .. } => {
            collect_expr_idents(lhs, idents);
            collect_expr_idents(rhs, idents);
        }
        Expr::Spanned { expr: inner, .. } | Expr::Not(inner) | Expr::Neg(inner) => {
            collect_expr_idents(inner, idents)
        }
        Expr::MemberAccess { expr, .. } => collect_expr_idents(expr, idents),
        Expr::List(items) => {
            for item in items {
                collect_expr_idents(item, idents);
            }
        }
        Expr::Map(entries) => {
            for (_, val) in entries {
                collect_expr_idents(val, idents);
            }
        }
        Expr::VarWithModifier { name, .. } => {
            idents.insert(name.clone());
        }
        Expr::ArithmeticExpansion(inner) => {
            collect_expr_idents(inner, idents);
            // Arithmetic text names variables bare: `$(( count + 1 ))`.
            if let Expr::String(parts) = inner.unpack() {
                for part in parts {
                    if let StringPart::Lit { text, .. } = part {
                        let mut word = String::new();
                        for c in text.chars().chain(std::iter::once(' ')) {
                            if c.is_ascii_alphanumeric() || c == '_' {
                                word.push(c);
                            } else if !word.is_empty() {
                                if !word.starts_with(|c: char| c.is_ascii_digit()) {
                                    idents.insert(std::mem::take(&mut word));
                                }
                                word.clear();
                            }
                        }
                    }
                }
            }
        }
        Expr::If {
            condition,
            then_body,
            else_body,
        } => {
            collect_expr_idents(condition, idents);
            for stmt in then_body {
                collect_stmt_idents(stmt, idents);
            }
            if let Some(body) = else_body {
                for stmt in body {
                    collect_stmt_idents(stmt, idents);
                }
            }
        }
        _ => {}
    }
}

fn collect_stmt_idents(stmt: &Stmt, idents: &mut FxHashSet<String>) {
    match stmt {
        Stmt::Expr(expr) => collect_expr_idents(expr, idents),
        Stmt::Local {
            expr: Some(expr), ..
        }
        | Stmt::Let { expr, .. }
        | Stmt::Assign { expr, .. }
        | Stmt::Return(expr) => collect_expr_idents(expr, idents),
        Stmt::Local { expr: None, .. } => {}
        Stmt::Update { expr, .. } => collect_expr_idents(expr, idents),
        Stmt::While {
            condition, body, ..
        } => {
            collect_expr_idents(condition, idents);
            for s in body {
                collect_stmt_idents(s, idents);
            }
        }
        Stmt::For { iter, body, .. } => {
            collect_expr_idents(iter, idents);
            for s in body {
                collect_stmt_idents(s, idents);
            }
        }
        Stmt::Match { expr, arms } => {
            collect_expr_idents(expr, idents);
            for arm in arms {
                for s in &arm.body {
                    collect_stmt_idents(s, idents);
                }
            }
        }
        Stmt::And(a, b) | Stmt::Or(a, b) => {
            collect_stmt_idents(a, idents);
            collect_stmt_idents(b, idents);
        }
        Stmt::Source { path, .. } => collect_expr_idents(path, idents),
        Stmt::WithCaps { caps, .. } => {
            for cap in caps {
                collect_expr_idents(cap, idents);
            }
        }
        Stmt::FnDef { body, .. } => {
            for s in body {
                collect_stmt_idents(s, idents);
            }
        }
        Stmt::TryCatch { try_body, .. } => {
            for s in try_body {
                collect_stmt_idents(s, idents);
            }
            // catch_var is the error binding — not a variable reference
        }
        _ => {}
    }
}

/// Helper that takes owned parameters to simplify Send/'static bounds for tokio::spawn.
pub fn execute_pipeline_owned(
    pipeline: Pipeline,
    env: Env,
    tx: PipeSender,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Diagnostic>> + Send>> {
    execute_pipeline_owned_with_input(pipeline, env, tx, None)
}

fn execute_pipeline_owned_with_input(
    pipeline: Pipeline,
    env: Env,
    tx: PipeSender,
    input: Option<PipeStream>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Diagnostic>> + Send>> {
    Box::pin(async move { execute_pipeline_with_input(&pipeline, &env, tx, input).await })
}

fn execute_pipeline_owned_with_input_and_cancellation(
    pipeline: Pipeline,
    env: Env,
    tx: PipeSender,
    input: Option<PipeStream>,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Diagnostic>> + Send>> {
    Box::pin(async move {
        execute_pipeline_with_input_and_cancellation(
            &pipeline,
            &env,
            tx,
            input,
            Some((cancel_tx, cancel_rx)),
        )
        .await
    })
}

#[derive(Clone)]
enum OutputRoute {
    Data,
    Diagnostic,
    File(Arc<tokio::sync::Mutex<tokio::fs::File>>),
    Closed,
}

#[derive(Clone)]
struct OutputRoutes {
    stdout: OutputRoute,
    stderr: OutputRoute,
}

enum PlannedStage {
    Ast {
        stage: PipelineStage,
        is_last: bool,
        /// Wire these destinations into the child's descriptor table when the
        /// command reaches the external fallback. `None` leaves routing to the
        /// output-route stage.
        stdio: Option<crate::stdio::StdioPlan>,
        /// An input redirection feeding the command that follows it. It records
        /// into that command's slot: a redirection that cannot be performed
        /// fails the command, so the command's status is the failure's.
        is_input: bool,
        /// Where the command this stage serves was written. A failure without
        /// a location of its own, the stage's or its redirection's, is located
        /// there.
        command_span: Option<fshell_core::span::Span>,
    },
    OutputRoute {
        routes: OutputRoutes,
        is_last: bool,
    },
    /// A command whose redirection could not be established. POSIX fails that
    /// command alone: the rest of the pipeline still runs, and the pipeline's
    /// status stays its last command's.
    Failure {
        message: String,
        command_span: Option<fshell_core::span::Span>,
    },
}

fn is_input_redirect(stage: &PipelineStage) -> bool {
    matches!(
        stage,
        PipelineStage::Read { .. }
            | PipelineStage::Heredoc { .. }
            | PipelineStage::HereString { .. }
    )
}

fn is_output_redirect(stage: &PipelineStage) -> bool {
    matches!(
        stage,
        PipelineStage::Write { .. } | PipelineStage::FdRedirect { .. }
    )
}

fn stdio_target(route: &OutputRoute) -> crate::stdio::StdioTarget {
    match route {
        OutputRoute::Data => crate::stdio::StdioTarget::Pipeline,
        OutputRoute::Diagnostic => crate::stdio::StdioTarget::Diagnostic,
        OutputRoute::File(file) => crate::stdio::StdioTarget::File(file.clone()),
        OutputRoute::Closed => crate::stdio::StdioTarget::Closed,
    }
}

fn stdio_plan(routes: &OutputRoutes) -> crate::stdio::StdioPlan {
    crate::stdio::StdioPlan {
        stdout: stdio_target(&routes.stdout),
        stderr: stdio_target(&routes.stderr),
    }
}

/// Why a pipeline could not be planned.
///
/// The distinction decides what the statement does next. A redirection that
/// cannot be established is a *command-level* failure: the shell reports it and
/// carries on with status 1, exactly as POSIX does when a redirect cannot be
/// opened. Anything else — an invalid pipeline shape, a denied capability — is an
/// engine-level error, which aborts the statement.
enum PlanError {
    Redirection(String),
    Engine(EngineError),
}

fn undo_write(append: bool) -> crate::undo::Write {
    if append {
        crate::undo::Write::Append
    } else {
        crate::undo::Write::Overwrite
    }
}

fn undo_failure(path: &str, error: &std::io::Error) -> String {
    format!("cannot keep an undo copy of '{path}': {error}")
}

async fn open_output_redirect(
    path: &fshell_core::Expr,
    append: bool,
    env: &Env,
) -> Result<Arc<tokio::sync::Mutex<tokio::fs::File>>, PlanError> {
    let path_val = match eval_expr(path, env).await {
        Ok(Val::String(s)) => s,
        Ok(other) => {
            return Err(PlanError::Redirection(format!(
                "redirect target must be a string path, got {:?}",
                other
            )));
        }
        Err(e) => {
            return Err(PlanError::Redirection(format!(
                "redirect path evaluation error: {}",
                e.message()
            )));
        }
    };
    let path_buf = env.resolve_path(&path_val);
    // A denied capability is not a redirection that failed: it is the shell
    // refusing to perform the operation, and it must abort.
    env.enforce_capability("write_redirect", CapAction::WriteFile(path_buf.clone()))
        .map_err(PlanError::Engine)?;

    let noclobber = env.options.read().noclobber;
    let is_dev_null = path_val == "/dev/null"
        || path_val.ends_with('/') && path_val.trim_end_matches('/') == "/dev/null";
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    if append {
        options.append(true);
    } else if noclobber && !is_dev_null {
        options.create_new(true);
    } else {
        options.truncate(true);
    }
    crate::undo::preserve(&path_buf, undo_write(append))
        .map_err(|e| PlanError::Redirection(undo_failure(&path_val, &e)))?;
    let file = options.open(&path_buf).await.map_err(|e| {
        if noclobber && !append && !is_dev_null && path_buf.exists() {
            PlanError::Redirection(format!("{path_val}: cannot overwrite existing file"))
        } else {
            PlanError::Redirection(format!(
                "{path_val}: {}",
                fshell_core::diagnostic::os_message(&e)
            ))
        }
    })?;
    Ok(Arc::new(tokio::sync::Mutex::new(file)))
}

async fn build_pipeline_plan(
    pipeline: &Pipeline,
    env: &Env,
) -> Result<Vec<PlannedStage>, Diagnostic> {
    // The router sends this form to the POSIX engine, so reaching it here means
    // native was chosen explicitly. Native cannot persist a redirection on the
    // shell, and silently doing nothing to the shell is worse than saying so.
    if crate::compat::exec_shell_redirection(pipeline) {
        return Err(EngineError::PipelinePlan {
            message: "`exec` with redirections changes the shell itself, which is POSIX semantics"
                .to_string(),
            span: None,
        }
        .into());
    }
    let mut boundaries = pipeline.boundaries.clone();
    if boundaries.is_empty() && pipeline.stages.len() > 1 {
        boundaries = pipeline
            .stages
            .iter()
            .enumerate()
            .skip(1)
            .scan(
                pipeline
                    .stages
                    .first()
                    .is_some_and(|stage| !is_input_redirect(stage) && !is_output_redirect(stage)),
                |saw_operation, (index, stage)| {
                    if !is_input_redirect(stage) && !is_output_redirect(stage) {
                        let boundary = (*saw_operation).then_some(index);
                        *saw_operation = true;
                        boundary
                    } else {
                        None
                    }
                },
            )
            .collect();
    }
    if boundaries
        .iter()
        .any(|&boundary| boundary > pipeline.stages.len())
        || boundaries.windows(2).any(|window| window[0] >= window[1])
    {
        return Err(EngineError::Generic {
            message: "invalid pipeline boundary metadata".to_string(),
            span: None,
        }
        .into());
    }

    let mut ranges = Vec::with_capacity(boundaries.len() + 1);
    let mut start = 0;
    for boundary in boundaries {
        ranges.push((start, boundary));
        start = boundary;
    }
    ranges.push((start, pipeline.stages.len()));

    let mut planned = Vec::new();
    for (segment_index, (start, end)) in ranges.iter().copied().enumerate() {
        let segment = &pipeline.stages[start..end];
        let inputs: Vec<_> = segment
            .iter()
            .filter(|stage| is_input_redirect(stage))
            .cloned()
            .collect();
        let outputs: Vec<_> = segment
            .iter()
            .filter(|stage| is_output_redirect(stage))
            .cloned()
            .collect();
        let operations: Vec<_> = segment
            .iter()
            .filter(|stage| !is_input_redirect(stage) && !is_output_redirect(stage))
            .cloned()
            .collect();

        let mut operations = operations;
        let mut inputs = inputs;
        if operations.is_empty() && inputs.len() == 1 {
            operations.push(inputs.pop().expect("checked above"));
        }

        let command_span = operations.iter().find_map(|stage| match stage {
            PipelineStage::CommandCall { span, .. } if span.source().is_some() => {
                Some(span.clone())
            }
            _ => None,
        });
        if operations.is_empty() {
            if inputs.is_empty() && outputs.is_empty() {
                continue;
            }
            return Err(EngineError::PipelinePlan {
                message: "pipeline redirection has no command stage".to_string(),
                span: None,
            }
            .into());
        }
        if operations.len() != 1 {
            return Err(EngineError::Generic {
                message: "pipeline segment contains more than one command stage".to_string(),
                span: None,
            }
            .into());
        }

        let is_last_segment = segment_index + 1 == ranges.len();
        for input in inputs {
            planned.push(PlannedStage::Ast {
                stage: input,
                is_last: false,
                stdio: None,
                is_input: true,
                command_span: command_span.clone(),
            });
        }

        let mut routes = OutputRoutes {
            stdout: OutputRoute::Data,
            stderr: OutputRoute::Diagnostic,
        };
        let has_output_route = !outputs.is_empty();
        // A redirection that cannot be established fails this command, not the
        // pipeline. Like a shell, stop at the first one: later redirections of
        // the same command are not performed.
        let mut redirection_failure = None;
        for redirect in outputs {
            if redirection_failure.is_some() {
                break;
            }
            match redirect {
                PipelineStage::Write {
                    path,
                    append,
                    redirect_stdout,
                    redirect_stderr,
                } => match open_output_redirect(&path, append, env).await {
                    Ok(file) => {
                        if redirect_stdout {
                            routes.stdout = OutputRoute::File(file.clone());
                        }
                        if redirect_stderr {
                            routes.stderr = OutputRoute::File(file);
                        }
                    }
                    Err(PlanError::Redirection(message)) => redirection_failure = Some(message),
                    // A denied capability is the shell refusing the operation,
                    // not a redirection that failed: it aborts.
                    Err(PlanError::Engine(error)) => return Err(error.into()),
                },
                PipelineStage::FdRedirect { src_fd, dst_fd } => {
                    if dst_fd == -1 {
                        match src_fd {
                            1 => routes.stdout = OutputRoute::Closed,
                            2 => routes.stderr = OutputRoute::Closed,
                            _ => {}
                        }
                    } else if matches!(dst_fd, 1 | 2) {
                        let destination = match dst_fd {
                            1 => routes.stdout.clone(),
                            2 => routes.stderr.clone(),
                            _ => unreachable!(),
                        };
                        match src_fd {
                            1 => routes.stdout = destination,
                            2 => routes.stderr = destination,
                            _ => {}
                        }
                    }
                }
                _ => unreachable!("non-output redirect in output plan"),
            }
        }

        let is_last = is_last_segment && !has_output_route;
        match redirection_failure {
            Some(message) => planned.push(PlannedStage::Failure {
                message,
                command_span,
            }),
            None => planned.push(PlannedStage::Ast {
                stage: operations.into_iter().next().expect("checked above"),
                is_last,
                stdio: has_output_route.then(|| stdio_plan(&routes)),
                is_input: false,
                command_span,
            }),
        }
        if has_output_route {
            planned.push(PlannedStage::OutputRoute {
                routes,
                is_last: is_last_segment,
            });
        }
    }
    Ok(planned)
}

/// Whether a stage may launch an external process: any command stage can,
/// once an external fallback is registered.
fn may_launch_processes(stages: &[PlannedStage], env: &Env) -> bool {
    (env.get_async_fallback_handler().is_some() || env.get_fallback_handler().is_some())
        && stages.iter().any(|planned| {
            matches!(
                planned,
                PlannedStage::Ast {
                    stage: PipelineStage::CommandCall { .. },
                    ..
                }
            )
        })
}

/// The text a redirect or the data path writes for a stage diagnostic.
///
/// `Auto` is compact here: the destination is not a terminal. An explicit
/// format is honoured, and a file or buffer never carries colour.
fn sink_text(
    diag: &Diagnostic,
    settings: fshell_render::RenderSettings,
    destination: fshell_render::Destination,
    policy: &dyn fshell_core::diagnostic::PolicyLookup,
) -> String {
    let settings = fshell_render::RenderSettings {
        // A file or the data path carries no escapes.
        color: fshell_render::ColorChoice::Never,
        ..settings
    };
    fshell_render::Sink::new(destination, settings)
        .render(diag, policy)
        .unwrap_or_default()
}

fn redirect_error(error: Diagnostic) -> Diagnostic {
    Diagnostic::engine(
        fshell_core::diagnostic::ErrorCode::RedirectionFailed,
        error.message(),
    )
}

async fn write_control(
    file: &mut tokio::fs::File,
    control: &ControlPayload,
    settings: fshell_render::RenderSettings,
    policy: &dyn fshell_core::diagnostic::PolicyLookup,
) -> std::io::Result<()> {
    if control_suppressed(control, policy) {
        return Ok(());
    }
    match control {
        ControlPayload::Stderr(StderrPayload::Text(text)) => {
            file.write_all(text.as_bytes()).await?;
            if !text.ends_with('\n') {
                file.write_all(b"\n").await?;
            }
        }
        ControlPayload::Stderr(StderrPayload::Bytes(bytes)) => file.write_all(bytes).await?,
        ControlPayload::Diagnostic(diag) => {
            file.write_all(
                sink_text(diag, settings, fshell_render::Destination::File, policy).as_bytes(),
            )
            .await?;
            file.write_all(b"\n").await?;
        }
    }
    Ok(())
}

/// Whether policy allows this control payload: an allowed diagnostic is
/// written nowhere, whatever destination the statement selected.
/// Where data-bound diagnostics land: the shell's stdout unless a capture owns
/// it.
fn data_destination(env: &Env) -> fshell_render::Destination {
    if env.is_captured || env.output.is_some() {
        fshell_render::Destination::Buffer
    } else {
        fshell_render::Destination::Stdout
    }
}

fn control_suppressed(
    control: &ControlPayload,
    policy: &dyn fshell_core::diagnostic::PolicyLookup,
) -> bool {
    match control {
        // A silence the shell chose itself: a false condition has no report,
        // and policy may silence a diagnostic of its own.
        ControlPayload::Diagnostic(diag) => {
            diag.is_condition_false() || diag.classify(policy).suppressed
        }
        ControlPayload::Stderr(_) => false,
    }
}

/// A control payload on a destination that carries data: `2>&1`, `1>&2` and
/// a pipeline that reads its predecessor's merged output.
fn control_as_data(
    control: ControlPayload,
    settings: fshell_render::RenderSettings,
    destination: fshell_render::Destination,
    policy: &dyn fshell_core::diagnostic::PolicyLookup,
) -> PipelinePayload {
    match control {
        ControlPayload::Stderr(StderrPayload::Text(text)) => {
            PipelinePayload::Data(Arc::new(Val::String(text)))
        }
        ControlPayload::Stderr(StderrPayload::Bytes(bytes)) => PipelinePayload::Bytes(bytes),
        ControlPayload::Diagnostic(diag) => PipelinePayload::Data(Arc::new(Val::String(
            sink_text(&diag, settings, destination, policy),
        ))),
    }
}

async fn write_redirect_file(
    file: &Arc<tokio::sync::Mutex<tokio::fs::File>>,
    payload: &PipelinePayload,
    settings: fshell_render::RenderSettings,
    policy: &dyn fshell_core::diagnostic::PolicyLookup,
) -> Result<(), Diagnostic> {
    let mut file = file.lock().await;
    let write_error = |error: std::io::Error| {
        Diagnostic::from(EngineError::IoError {
            message: format!("redirect write error: {error}"),
            span: None,
        })
    };
    match payload {
        PipelinePayload::Data(value) => {
            if let Val::Blob(bytes) = &**value {
                file.write_all(bytes).await.map_err(write_error)?;
                return Ok(());
            }
            let text = crate::eval::external_text(value);
            file.write_all(text.as_bytes()).await.map_err(write_error)?;
            if !text.ends_with('\n') {
                file.write_all(b"\n").await.map_err(write_error)?;
            }
        }
        PipelinePayload::Bytes(bytes) => {
            file.write_all(bytes).await.map_err(write_error)?;
        }
        PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Bytes(bytes))) => {
            file.write_all(bytes).await.map_err(write_error)?;
        }
        PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Text(text))) => {
            file.write_all(text.as_bytes()).await.map_err(write_error)?;
            if !text.ends_with('\n') {
                file.write_all(b"\n").await.map_err(write_error)?;
            }
        }
        PipelinePayload::Control(ControlPayload::Diagnostic(diag)) => {
            let rendered = sink_text(diag, settings, fshell_render::Destination::File, policy);
            file.write_all(rendered.as_bytes())
                .await
                .map_err(write_error)?;
            file.write_all(b"\n").await.map_err(write_error)?;
        }
    }
    Ok(())
}

async fn route_payload(
    payload: PipelinePayload,
    route: &OutputRoute,
    out_tx: &PipeSender,
    env: &Env,
) -> Result<(), Diagnostic> {
    if let PipelinePayload::Control(control) = &payload
        && control_suppressed(control, env)
    {
        return Ok(());
    }
    let settings = env.render_settings();
    match route {
        OutputRoute::Data => {
            let payload = match payload {
                PipelinePayload::Control(control) => {
                    control_as_data(control, settings, data_destination(env), env)
                }
                other => other,
            };
            out_tx
                .send(payload)
                .await
                .map_err(|_| EngineError::PipelineError {
                    message: "pipeline output channel closed".to_string(),
                    span: None,
                })?;
        }
        OutputRoute::Diagnostic => {
            // Payloads routed to fd 2 are stream content, never diagnostics:
            // tag them so the statement boundary routes the bytes without
            // recording a failure.
            let payload = match payload {
                PipelinePayload::Data(value) => PipelinePayload::stderr_text(value.to_text()),
                // Raw bytes stay raw: a record would gain a newline.
                PipelinePayload::Bytes(bytes) => PipelinePayload::stderr_bytes(bytes),
                other => other,
            };
            out_tx
                .send(payload)
                .await
                .map_err(|_| EngineError::PipelineError {
                    message: "pipeline output channel closed".to_string(),
                    span: None,
                })?;
        }
        OutputRoute::File(file) => write_redirect_file(file, &payload, settings, env).await?,
        OutputRoute::Closed => {}
    }
    Ok(())
}

/// One turn of [`execute_output_route`]: a payload from one of its streams, or the
/// end of one of them.
enum RouteInput {
    Payload(PipelinePayload),
    DataClosed,
    ControlClosed,
}

/// Take the next payload from whichever destination's stream has one.
///
/// `data` is the last stage's output and `controls` is every stderr payload and
/// diagnostic earlier stages emitted. They are different destinations' worth of
/// output, so their relative order is not meaningful; within `controls` the
/// order is the order they were emitted. `Receiver::recv` is cancellation-safe.
async fn next_route_input(
    data: Option<&mut PipeStream>,
    controls: Option<&mut PipeStream>,
) -> Option<RouteInput> {
    match (data, controls) {
        (None, None) => None,
        (Some(rx), None) => Some(match rx.recv().await {
            Some(payload) => RouteInput::Payload(payload),
            None => RouteInput::DataClosed,
        }),
        (None, Some(rx)) => Some(match rx.recv().await {
            Some(payload) => RouteInput::Payload(payload),
            None => RouteInput::ControlClosed,
        }),
        (Some(data_rx), Some(controls_rx)) => Some(tokio::select! {
            payload = data_rx.recv() => match payload {
                Some(payload) => RouteInput::Payload(payload),
                None => RouteInput::DataClosed,
            },
            payload = controls_rx.recv() => match payload {
                Some(payload) => RouteInput::Payload(payload),
                None => RouteInput::ControlClosed,
            },
        }),
    }
}

async fn execute_output_route(
    routes: OutputRoutes,
    mut data: Option<PipeStream>,
    mut controls: Option<PipeStream>,
    out_tx: PipeSender,
    env: Env,
) {
    // Two streams meet at the boundary: the last stage's data, routed by payload
    // kind, and the control stream every earlier stage contributed to. Routing
    // both here is what makes a redirect move text without erasing the failure
    // it reports.
    loop {
        let Some(next) = next_route_input(data.as_mut(), controls.as_mut()).await else {
            break;
        };
        let payload = match next {
            RouteInput::Payload(payload) => payload,
            RouteInput::DataClosed => {
                // Everything upstream has finished: its fork tasks dropped
                // their control senders before closing the data stream. Drain
                // what they queued and stop. Waiting for the shared channel to
                // close would deadlock against every downstream non-last stage,
                // whose fork holds another sender while it waits for this
                // route's output.
                if let Some(controls_rx) = controls.as_mut() {
                    while let Ok(payload) = controls_rx.try_recv() {
                        if let Err(error) =
                            route_payload(payload, &routes.stderr, &out_tx, &env).await
                        {
                            let diag = redirect_error(error);
                            env.record_stage_failure(diag.clone());
                            let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                            break;
                        }
                    }
                }
                break;
            }
            RouteInput::ControlClosed => {
                controls = None;
                continue;
            }
        };
        // Cancellation discards stale data, but a diagnostic must still reach
        // its redirected destination after the failure stops the data workers.
        if !matches!(&payload, PipelinePayload::Control(_)) && env.pipeline_cancelled() {
            continue;
        }
        let route = match &payload {
            PipelinePayload::Control(_) => &routes.stderr,
            _ => &routes.stdout,
        };
        if let Err(error) = route_payload(payload, route, &out_tx, &env).await {
            // A destination that cannot be written is a command-level failure:
            // the pipeline reports it and carries on with status 1.
            let diag = redirect_error(error);
            env.record_stage_failure(diag.clone());
            let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
            break;
        }
    }
    for route in [&routes.stdout, &routes.stderr] {
        if let OutputRoute::File(file) = route {
            let mut file = file.lock().await;
            let _ = file.flush().await;
        }
    }
}

async fn join_stage_tasks(stage_tasks: Vec<tokio::task::JoinHandle<()>>) -> Result<(), Diagnostic> {
    for task in stage_tasks {
        task.await.map_err(|error| EngineError::PipelineError {
            message: format!("pipeline stage task failed: {error}"),
            span: None,
        })?;
    }
    Ok(())
}

async fn join_pipeline_stages(
    stage_tasks: Vec<tokio::task::JoinHandle<()>>,
    env: &Env,
    pipeline_job: Option<&Arc<crate::job_control::PipelineJobContext>>,
) -> Result<(), Diagnostic> {
    let result = join_stage_tasks(stage_tasks).await;
    if let Some(job) = pipeline_job {
        job.finish(env);
    }
    result
}

/// Set up tokio inter-stage channels and run pipeline steps.
pub async fn execute_pipeline(
    pipeline: &Pipeline,
    env: &Env,
    tx: PipeSender,
) -> Result<(), Diagnostic> {
    execute_pipeline_with_input(pipeline, env, tx, None).await
}

async fn execute_pipeline_with_input(
    pipeline: &Pipeline,
    env: &Env,
    tx: PipeSender,
    initial_input: Option<PipeStream>,
) -> Result<(), Diagnostic> {
    execute_pipeline_with_input_and_cancellation(pipeline, env, tx, initial_input, None).await
}

async fn execute_pipeline_with_input_and_cancellation(
    pipeline: &Pipeline,
    env: &Env,
    tx: PipeSender,
    initial_input: Option<PipeStream>,
    cancellation: Option<(
        tokio::sync::watch::Sender<bool>,
        tokio::sync::watch::Receiver<bool>,
    )>,
) -> Result<(), Diagnostic> {
    let pipeline_id = env.trace.next_pipeline_id();
    let mut attrs = serde_json::Map::new();
    attrs.insert(
        "stage_count".into(),
        serde_json::json!(pipeline.stages.len()),
    );
    if let Some(id) = pipeline_id {
        attrs.insert("pipeline_id".into(), serde_json::json!(id.0));
    }
    let mut span = env
        .trace
        .span(env.trace_context, "pipeline.execute", env.trace_mode, attrs);
    let pipeline_env = if let Some(span) = &span {
        env.with_trace_context(span.context())
    } else {
        env.clone()
    };
    let result = execute_pipeline_inner(
        pipeline,
        &pipeline_env,
        tx,
        initial_input,
        cancellation,
        pipeline_id,
    )
    .await;
    if let Some(mut span) = span.take() {
        // The statement's finalizer has not committed yet, so what the pipeline
        // has recorded so far is all there is to report.
        let exit_code = pipeline_env
            .stage
            .as_ref()
            .map(|stage| {
                crate::pipeline_finalize(
                    stage.outcomes(),
                    Vec::new(),
                    pipeline_env.options.read().pipefail,
                )
                .exit_code
            })
            .unwrap_or(0);
        span.add_attr("exit_code", exit_code);
        span.finish(if result.is_ok() {
            crate::trace::SpanOutcome::Ok
        } else {
            crate::trace::SpanOutcome::Error
        });
    }
    result
}

async fn execute_pipeline_inner(
    pipeline: &Pipeline,
    env: &Env,
    tx: PipeSender,
    initial_input: Option<PipeStream>,
    cancellation: Option<(
        tokio::sync::watch::Sender<bool>,
        tokio::sync::watch::Receiver<bool>,
    )>,
    pipeline_id: Option<crate::trace::PipelineId>,
) -> Result<(), Diagnostic> {
    if pipeline.stages.is_empty() {
        return Ok(());
    }
    // Input fed from outside has no declared shape; one the pipeline produces
    // itself is checked before any stage starts.
    if initial_input.is_none()
        && let Err(error) = crate::shape::check(pipeline, env)
    {
        let _ = tx.send(PipelinePayload::diagnostic(error)).await;
        return Ok(());
    }
    let stages = build_pipeline_plan(pipeline, env).await?;
    let presents_long = crate::presentation::orders_listing_long(pipeline, env);
    // A multi-stage foreground pipeline is one terminal job. Every external
    // process launched by its stages shares this context, and its final owner
    // returns the terminal after all stage tasks have joined.
    let pipeline_job =
        if env.pipeline_job.is_none() && stages.len() > 1 && may_launch_processes(&stages, env) {
            let owns_terminal = !env.is_captured
                && unsafe {
                    libc::isatty(libc::STDIN_FILENO) == 1 && libc::isatty(libc::STDOUT_FILENO) == 1
                };
            Some(Arc::new(crate::job_control::PipelineJobContext::new(
                unsafe { libc::getpgrp() },
                owns_terminal,
            )))
        } else {
            None
        };
    let stage_pipeline_job = pipeline_job.clone().or_else(|| env.pipeline_job.clone());

    let (cancel_tx, cancel_rx) = cancellation.unwrap_or_else(|| tokio::sync::watch::channel(false));
    let mut current_rx = initial_input;
    let mut stage_tasks = Vec::new();
    let mut stage_span: Option<crate::trace::TraceSpan> = None;
    macro_rules! spawn_stage {
        ($future:expr) => {{
            let span = stage_span.take();
            let future = $future;
            stage_tasks.push(tokio::spawn(async move {
                future.await;
                if let Some(span) = span {
                    span.finish(crate::trace::SpanOutcome::Ok);
                }
            }));
        }};
    }
    macro_rules! spawn_blocking_stage {
        ($closure:expr) => {{
            let span = stage_span.take();
            let closure = $closure;
            stage_tasks.push(tokio::task::spawn_blocking(move || {
                closure();
                if let Some(span) = span {
                    span.finish(crate::trace::SpanOutcome::Ok);
                }
            }));
        }};
    }

    // The pipeline's ledger: one slot per command stage, plus the boundary slot
    // the driving env writes to. Only the planner knows how many command stages
    // there really are.
    let outcomes = match env.stage.as_ref() {
        Some(stage) => stage.outcomes().clone(),
        None => crate::execution::PipelineOutcomes::new(),
    };
    outcomes.set_stages(
        stages
            .iter()
            .filter(|planned| {
                matches!(
                    planned,
                    PlannedStage::Ast {
                        is_input: false,
                        ..
                    } | PlannedStage::Failure { .. }
                )
            })
            .count(),
    );

    // Diagnostics travel on their own channel rather than in the data stream: a
    // failure marker must reach the pipeline's diagnostic destination even when a
    // later stage never reads its input. Every hop forks one off below; the
    // output-route stage (or the caller's stream, when no route is planned) is
    // where they come back together.
    let (control_tx, control_rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
    let mut control_rx = Some(control_rx);

    // What each stage needs from its input, in plan order. The engine converts
    // at the edge into exactly this, so the entry is the stage's own
    // requirement; the next one is also handed to a producer, for the one
    // decode only the producer knows (the bridge's table grammars).
    let input_preferences: Vec<_> = stages
        .iter()
        .map(|stage| match stage {
            PlannedStage::Ast {
                stage: PipelineStage::CommandCall { name, .. },
                ..
            } => env.command_input_preference(name),
            // These read values, so a byte stream reaching them is decoded.
            // A boundary operator is the explicit conversion and reads text
            // itself, but a producer that can type its own output may do so
            // before it (`ps aux | @json`).
            PlannedStage::Ast {
                stage:
                    PipelineStage::Filter { .. }
                    | PipelineStage::Map { .. }
                    | PipelineStage::Count
                    | PipelineStage::Mark { .. }
                    | PipelineStage::Sort { .. }
                    | PipelineStage::Limit { .. }
                    | PipelineStage::Traverse { .. }
                    | PipelineStage::BoundaryOperator { .. },
                ..
            } => crate::InputPreference::Records,
            // Every other stage reads both representations and forwards the
            // one it was given, as does the presentation route.
            _ => crate::InputPreference::Either,
        })
        .collect();
    // Ledger slots are per *command*, so they are addressed by command
    // ordinal, not by position among planned stages (which include routes).
    let mut commands_seen = 0usize;
    for (stage_index, planned_stage) in stages.into_iter().enumerate() {
        if let Some(span) = stage_span.take() {
            span.finish(crate::trace::SpanOutcome::Cancelled);
        }
        if env.pipeline_cancelled() {
            break;
        }
        let stage_id = crate::trace::StageId(stage_index.min(u32::MAX as usize) as u32);
        let stage_kind = if matches!(&planned_stage, PlannedStage::OutputRoute { .. }) {
            "output_route"
        } else {
            "ast"
        };
        let mut attrs = serde_json::Map::new();
        attrs.insert("stage_id".into(), serde_json::json!(stage_id.0));
        attrs.insert("stage_index".into(), serde_json::json!(stage_index));
        attrs.insert("stage_kind".into(), serde_json::json!(stage_kind));
        if let Some(id) = pipeline_id {
            attrs.insert("pipeline_id".into(), serde_json::json!(id.0));
        }
        stage_span = env
            .trace
            .span(env.trace_context, "pipeline.stage", env.trace_mode, attrs);
        let (stage_tx, mut stage_rx) = crate::pipe_channel(pipeline_channel_size(env));
        let mut env_clone = env.clone();
        env_clone.presents_long = presents_long;
        env_clone.pipeline_job = stage_pipeline_job.clone();
        // Every command records into its own slot. A redirection route belongs
        // to the command it follows; only the route after the last command is
        // the pipeline's own output boundary.
        let stage_slot = match &planned_stage {
            // An input redirection records into the command it feeds.
            PlannedStage::Ast { is_input: true, .. } => {
                crate::execution::Slot::Stage(commands_seen)
            }
            PlannedStage::Ast { .. } | PlannedStage::Failure { .. } => {
                commands_seen += 1;
                crate::execution::Slot::Stage(commands_seen - 1)
            }
            PlannedStage::OutputRoute { is_last: true, .. } => crate::execution::Slot::Boundary,
            PlannedStage::OutputRoute { .. } => {
                crate::execution::Slot::Stage(commands_seen.saturating_sub(1))
            }
        };
        env_clone.attach_stage(outcomes.clone(), stage_slot);
        env_clone.attach_pipeline_stop(cancel_rx.clone());
        env_clone.attach_downstream_input(
            input_preferences
                .get(stage_index + 1)
                .copied()
                .unwrap_or_default(),
        );
        // A plan belongs to one command stage. Nested pipelines must not inherit
        // the redirections of the statement that contains them.
        env_clone.stdio_plan = None;
        let stage_is_output_route = matches!(&planned_stage, PlannedStage::OutputRoute { .. });
        let stage_is_command = matches!(
            &planned_stage,
            PlannedStage::Ast {
                stage: PipelineStage::CommandCall { .. },
                ..
            }
        );
        let stage_is_boundary = matches!(
            &planned_stage,
            PlannedStage::Ast {
                stage: PipelineStage::BoundaryOperator { .. },
                ..
            }
        );
        let (stage_clone, is_last) = match planned_stage {
            PlannedStage::Ast {
                stage,
                is_last,
                stdio,
                is_input: _,
                command_span,
            } => {
                env_clone.stdio_plan = stdio;
                env_clone.stage_span = command_span;
                (Some(stage), is_last)
            }
            PlannedStage::Failure {
                message,
                command_span,
            } => {
                // The command never starts. Its diagnostic still travels through
                // the following route stage, so redirection decides where it is
                // shown without deciding whether the command failed.
                let diag = fshell_core::Diagnostic::for_code(
                    fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                    message,
                )
                .maybe_with_span(command_span);
                let env_for_failure = env_clone.clone();
                spawn_stage!(async move {
                    env_for_failure.record_stage_failure(diag.clone());
                    let _ = stage_tx.send(PipelinePayload::diagnostic(diag)).await;
                });
                current_rx = Some(stage_rx);
                continue;
            }
            PlannedStage::OutputRoute { routes, is_last } => {
                let out_tx = if is_last { tx.clone() } else { stage_tx };
                let current_rx_for_route = current_rx.take();
                let controls_for_route = control_rx.take();
                let env_for_route = env_clone.clone();
                spawn_stage!(async move {
                    execute_output_route(
                        routes,
                        current_rx_for_route,
                        controls_for_route,
                        out_tx,
                        env_for_route,
                    )
                    .await;
                });
                current_rx = Some(stage_rx);
                continue;
            }
        };
        let stage_clone = stage_clone.expect("AST planned stage");
        if current_rx.is_none() && consumes_records(&stage_clone) {
            current_rx = crate::standard_input::stream(&env_clone, pipeline_channel_size(env));
        }
        // The presentation route renders records itself; every other stage is
        // handed its input in the representation its contract names. This runs
        // after the shell's own standard input is attached, so a stage with no
        // producer is fed exactly like one with a producer.
        // A command converts after dispatch has decided which implementation
        // runs; every other stage knows its representation here.
        if !stage_is_output_route && !stage_is_boundary && !stage_is_command {
            current_rx =
                current_rx.map(|rx| adapt_input(rx, input_preferences[stage_index], &env_clone));
        }
        env_clone.is_last_stage = is_last;
        let out_tx = if is_last { tx.clone() } else { stage_tx };
        let out_tx = match &env_clone.stage_span {
            Some(span) => out_tx.at(span),
            None => out_tx,
        };

        match stage_clone {
            PipelineStage::CommandCall {
                name,
                args,
                env: inline_env,
                span,
            } => {
                let is_var = if args.is_empty() {
                    let has_var = {
                        let vars = lock_vars!(env_clone.vars.read());
                        vars.contains_key(&name)
                    };
                    let has_cell = if !has_var
                        && env_clone
                            .reactive
                            .has_cells
                            .load(std::sync::atomic::Ordering::Relaxed)
                    {
                        let cells = lock_reactive!(env_clone.reactive.cells.read());
                        cells.contains_key(&name)
                    } else {
                        false
                    };
                    if has_cell || has_var {
                        !resolves_to_command(&env_clone, &name)
                    } else {
                        false
                    }
                } else {
                    false
                };

                if name.starts_with('$') || is_var {
                    let var_name = if name.starts_with('$') {
                        name.trim_start_matches('$').to_string()
                    } else {
                        name.clone()
                    };
                    let val = {
                        let mut found = {
                            if let Some(ref locals) = env_clone.local_vars
                                && let Some(val) = locals.get(&var_name)
                            {
                                Some(val)
                            } else {
                                let vars = lock_vars!(env_clone.vars.read());
                                vars.get(&var_name).cloned()
                            }
                        };
                        if found.is_none()
                            && env_clone
                                .reactive
                                .has_cells
                                .load(std::sync::atomic::Ordering::Relaxed)
                        {
                            let cells = lock_reactive!(env_clone.reactive.cells.read());
                            if let Some(rx) = cells.get(&var_name) {
                                env_clone.track_cell(var_name.clone());
                                found = Some(Val::List((**rx.borrow()).clone()));
                            }
                        }
                        found.ok_or_else(|| {
                            EngineError::from(format!("Undefined variable: {var_name}"))
                        })?
                    };
                    spawn_stage!(async move {
                        match val {
                            Val::List(list) => {
                                for item in list {
                                    let _ =
                                        out_tx.send(PipelinePayload::Data(Arc::new(item))).await;
                                }
                            }
                            other => {
                                let _ = out_tx.send(PipelinePayload::Data(Arc::new(other))).await;
                            }
                        }
                    });
                } else {
                    // Alias resolution: expand alias before anything else.
                    // Build the full source string by appending serialized args,
                    // re-parse, and eval in the current environment.
                    //
                    // Skip aliases that shadow a builtin, user function, or
                    // variable — they would just cause confusion or infinite
                    // recursion through eval_expr → collect_pipeline.
                    if let Some(expansion) = expandable_alias(&env_clone, &name) {
                        // Evaluate extra args so variables are resolved before
                        // we serialize them back into source form.
                        let mut extra_args = Vec::new();
                        for arg in args {
                            extra_args.push(eval_expr(&arg, &env_clone).await?);
                        }
                        spawn_stage!(run_alias_stage(AliasStage {
                            name,
                            expansion,
                            extra_args,
                            env: env_clone,
                            out_tx,
                            input: current_rx.take(),
                            cancel_tx: cancel_tx.clone(),
                            cancel_rx: cancel_rx.clone(),
                        }));
                    } else {
                        // Alias shadows builtin/function — surface a diagnostic unless silenced.
                        if !env_clone.options.read().quiet_aliases
                            && env_clone.get_alias(&name).is_some()
                            && (env_clone.get_builtin(&name).is_some()
                                || function_exists(&env_clone, &name))
                        {
                            let _ = out_tx
                                .send(PipelinePayload::diagnostic(Diagnostic::warning(
                                    fshell_core::diagnostic::ErrorCode::PipelineError,
                                    format!(
                                        "alias '{name}' shadows a builtin or function: expansion skipped (setopt quiet_aliases to silence)"
                                    ),
                                )))
                                .await;
                        }
                        // Evaluate and apply inline env vars BEFORE evaluating args
                        // so that $VAR references in args resolve to the inline values.
                        let mut evaluated_env: Vec<(String, String)> = Vec::new();
                        for (key, expr) in &inline_env {
                            let val = eval_expr(expr, &env_clone).await?;
                            let val_str = match &val {
                                Val::String(s) => s.clone(),
                                Val::Int(i) => i.to_string(),
                                Val::Float(f) => f.to_string(),
                                Val::Bool(b) => b.to_string(),
                                Val::Null => String::new(),
                                other => format!("{:?}", other),
                            };
                            evaluated_env.push((key.clone(), val_str));
                        }
                        let mut saved_env_values: Vec<(ustr::Ustr, Option<Val>)> = Vec::new();
                        let mut saved_top_values: Vec<(String, Option<Val>)> = Vec::new();
                        if !evaluated_env.is_empty() {
                            let mut vars = env_clone.vars.write();
                            // Set in env map (for external process visibility)
                            let env_map = vars.entry("env".to_string()).or_insert_with(|| {
                                Val::Map(fshell_core::FxIndexMap::with_hasher(
                                    fxhash::FxBuildHasher::default(),
                                ))
                            });
                            if let Val::Map(map) = env_map {
                                for (key, val_str) in &evaluated_env {
                                    let ukey = ustr::ustr(key);
                                    saved_env_values.push((ukey, map.get(&ukey).cloned()));
                                    map.insert(ukey, Val::String(val_str.clone()));
                                }
                            }
                            // Set at top level too (for $VAR resolution in args)
                            for (key, val_str) in &evaluated_env {
                                saved_top_values.push((key.clone(), vars.get(key).cloned()));
                                vars.insert(key.clone(), Val::String(val_str.clone()));
                            }
                        }

                        let mut name = name;
                        let mut corrected = false;
                        let is_interactive = unsafe {
                            current_rx.is_none()
                                && is_last
                                && libc::isatty(0) == 1
                                && crate::is_stdout_a_tty()
                        };
                        let raw_args = expand_command_args(&args, &env_clone).await?;
                        let cnf_debug = std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1");
                        if is_interactive && env_clone.options.read().did_you_mean {
                            let env_path = Some(env_clone.vars.read()).and_then(|vars| {
                                vars.get("PATH")
                                    .and_then(|pv| {
                                        if let Val::String(s) = pv {
                                            Some(s.clone())
                                        } else {
                                            None
                                        }
                                    })
                                    .or_else(|| {
                                        vars.get("env").and_then(|v| {
                                            if let Val::Map(map) = v {
                                                map.get(&ustr("PATH")).and_then(|pv| {
                                                    if let Val::String(s) = pv {
                                                        Some(s.clone())
                                                    } else {
                                                        None
                                                    }
                                                })
                                            } else {
                                                None
                                            }
                                        })
                                    })
                            });
                            let dym_start = std::time::Instant::now();
                            let is_valid = resolves_to_command(&env_clone, &name);
                            if cnf_debug {
                                eprintln!(
                                    "[cnf_debug] {}:{}: DYM check is_valid={}, took={:?}",
                                    file!(),
                                    line!(),
                                    is_valid,
                                    dym_start.elapsed()
                                );
                            }

                            if !is_valid
                                && let Some(corr) =
                                    get_suggested_command(&name, &env_clone, env_path.as_deref())
                            {
                                use std::io::Write;
                                let arg_strs: Vec<String> =
                                    raw_args.iter().map(|v| v.to_text()).collect();
                                let command_line = quoted_command_line(&corr, &arg_strs);
                                let diagnostic =
                                    Diagnostic::command_not_found(&name, Some(span.clone()))
                                        .with_suggestion(format!("`{corr}`"));
                                // A policy that allows the code, or a `try --status`
                                // that catches command failures, owns the report.
                                let silent = env_clone.classify(&diagnostic).suppressed
                                    || env_clone.catch_command_failures;
                                let suggestion_mode = env_clone.options.read().suggestion_mode;
                                // The edit a deferred correction offers belongs to
                                // the report: it is drawn and recorded with it, and
                                // only the line editor reads the `e` it offers.
                                let offers_edit =
                                    matches!(suggestion_mode, SuggestionMode::Deferred)
                                        && !silent
                                        && env_clone.prompt.line_editor.load(Ordering::Acquire);
                                let diagnostic = if offers_edit {
                                    diagnostic.with_trailing_line(format!(
                                        "press `e` to edit `{command_line}`"
                                    ))
                                } else {
                                    diagnostic
                                };
                                let report_failure = |env: &Env| {
                                    env.record_stage_failure(diagnostic.clone());
                                    env.record_diagnostic(&diagnostic);
                                    env.report_stage_error_code(127);
                                    env.set_exit_code(127);
                                };
                                if !silent {
                                    env_clone.render_diagnostic(&diagnostic);
                                }
                                match suggestion_mode {
                                    SuggestionMode::Blocking if !silent => {
                                        // An answer is a line, so it needs the
                                        // terminal's own discipline even while
                                        // the session holds it raw for the line
                                        // editor.
                                        let _cooked = match crate::cook_terminal_for_reading() {
                                            Ok(cooked) => cooked,
                                            Err(error) => {
                                                env_clone.render_diagnostic(
                                                    &Diagnostic::from_io(
                                                        "cannot prepare the terminal for the suggestion",
                                                        &error,
                                                    ),
                                                );
                                                report_failure(&env_clone);
                                                return join_pipeline_stages(
                                                    stage_tasks,
                                                    env,
                                                    pipeline_job.as_ref(),
                                                )
                                                .await;
                                            }
                                        };
                                        eprint!("run `{command_line}`? [y/N] > ");
                                        let _ = std::io::stderr().flush();
                                        let mut ans = String::new();
                                        'read: loop {
                                            if env_clone
                                                .job_control
                                                .sigint_pending
                                                .load(Ordering::Acquire)
                                            {
                                                env_clone
                                                    .job_control
                                                    .sigint_pending
                                                    .store(false, Ordering::SeqCst);
                                                report_failure(&env_clone);
                                                return join_pipeline_stages(
                                                    stage_tasks,
                                                    env,
                                                    pipeline_job.as_ref(),
                                                )
                                                .await;
                                            }
                                            let mut pfd = libc::pollfd {
                                                fd: 0,
                                                events: libc::POLLIN,
                                                revents: 0,
                                            };
                                            // SAFETY: poll is async-signal-safe. pfd is a
                                            // stack-local struct, fd 0 is stdin.
                                            let ret = unsafe { libc::poll(&mut pfd, 1, 20) };
                                            if ret > 0 {
                                                let mut buf = [0u8; 256];
                                                // SAFETY: read is async-signal-safe. buf is a
                                                // stack array of known size. fd 0 is stdin.
                                                let n = unsafe {
                                                    libc::read(
                                                        0,
                                                        buf.as_mut_ptr() as *mut libc::c_void,
                                                        buf.len(),
                                                    )
                                                };
                                                if n > 0 {
                                                    let s = std::str::from_utf8(&buf[..n as usize])
                                                        .unwrap_or("");
                                                    ans.push_str(s.trim_end_matches(['\n', '\r']));
                                                }
                                                break 'read;
                                            }
                                        }
                                        let choice = ans.trim().to_lowercase();
                                        if choice == "y" || choice == "yes" {
                                            name = corr;
                                            corrected = true;
                                        } else {
                                            // The report above is the failure; running the
                                            // missing name would report it a second time.
                                            report_failure(&env_clone);
                                            return join_pipeline_stages(
                                                stage_tasks,
                                                env,
                                                pipeline_job.as_ref(),
                                            )
                                            .await;
                                        }
                                    }
                                    SuggestionMode::Blocking => {
                                        report_failure(&env_clone);
                                        return join_pipeline_stages(
                                            stage_tasks,
                                            env,
                                            pipeline_job.as_ref(),
                                        )
                                        .await;
                                    }
                                    SuggestionMode::Deferred => {
                                        report_failure(&env_clone);
                                        if offers_edit {
                                            *env_clone.prompt.pending_suggestion.write() =
                                                Some(PendingSuggestion { command_line });
                                        }
                                        return join_pipeline_stages(
                                            stage_tasks,
                                            env,
                                            pipeline_job.as_ref(),
                                        )
                                        .await;
                                    }
                                }
                            }
                        }

                        let evaluated_args = env_clone.builtin_arguments(&name, raw_args);
                        // A builtin shadowing a standard utility hands the
                        // utility every invocation it does not implement.
                        let builtin_declines = env_clone.builtin_declines(
                            &name,
                            &evaluated_args,
                            current_rx.is_some(),
                        );
                        // The invocation that actually runs decides the input
                        // representation: the builtin's contract, or bytes for
                        // the utility it hands a declined call to.
                        let input = if builtin_declines {
                            crate::InputPreference::Bytes
                        } else {
                            env_clone.command_input_preference(&name)
                        };
                        let mut current_rx =
                            current_rx.map(|rx| adapt_input(rx, input, &env_clone));
                        // Helper to restore env values after command execution
                        fn restore_inline_env(
                            env: &Env,
                            saved_env: Vec<(ustr::Ustr, Option<Val>)>,
                            saved_top: Vec<(String, Option<Val>)>,
                        ) {
                            {
                                let mut vars = env.vars.write(); // Restore env map entries
                                if let Some(Val::Map(map)) = vars.get_mut("env") {
                                    for (key, orig_val) in saved_env {
                                        match orig_val {
                                            Some(v) => {
                                                map.insert(key, v);
                                            }
                                            None => {
                                                map.swap_remove(&key);
                                            }
                                        }
                                    }
                                }
                                // Restore top-level entries
                                for (key, orig_val) in saved_top {
                                    match orig_val {
                                        Some(v) => {
                                            vars.insert(key, v);
                                        }
                                        None => {
                                            vars.remove(&key);
                                        }
                                    }
                                }
                            }
                        }

                        // POSIX functions have their own explicit registry.
                        // They must not be represented as native AST functions
                        // with a synthetic comment body.
                        let posix_fn_handler = if env_clone.posix_fns.read().contains_key(&name) {
                            crate::posix_handler()
                        } else {
                            None
                        };
                        // Native functions are looked up in one read, so the
                        // body captured is the one found.
                        let user_fn = env_clone.fns.read().get(&name).cloned();
                        // A correction can name an alias, which dispatch
                        // resolves before the prompt; expand it now, exactly as
                        // if it had been typed.
                        if corrected && let Some(expansion) = expandable_alias(&env_clone, &name) {
                            let env_for_alias = env_clone.clone();
                            let saved_env = std::mem::take(&mut saved_env_values);
                            let saved_top = std::mem::take(&mut saved_top_values);
                            let alias_cancel_tx = cancel_tx.clone();
                            let alias_cancel_rx = cancel_rx.clone();
                            let alias_input = current_rx.take();
                            spawn_stage!(async move {
                                run_alias_stage(AliasStage {
                                    name,
                                    expansion,
                                    extra_args: evaluated_args,
                                    env: env_for_alias.clone(),
                                    out_tx,
                                    input: alias_input,
                                    cancel_tx: alias_cancel_tx,
                                    cancel_rx: alias_cancel_rx,
                                })
                                .await;
                                restore_inline_env(&env_for_alias, saved_env, saved_top);
                            });
                        } else if let Some(handler) = posix_fn_handler {
                            spawn_stage!(async move {
                                let evaluated_arg_strs: Vec<String> = evaluated_args
                                    .iter()
                                    .map(|v| match v {
                                        Val::String(s) => s.clone(),
                                        other => other.to_text(),
                                    })
                                    .collect();
                                let cmd_script = format!("{} \"$@\"", name);
                                match handler(
                                    Arc::new(fshell_core::span::SourceFile::internal(cmd_script)),
                                    evaluated_arg_strs,
                                    env_clone.clone(),
                                    true,
                                )
                                .await
                                {
                                    Ok((_code, Some(bytes))) => {
                                        let _ =
                                            out_tx.send(PipelinePayload::Bytes(bytes.into())).await;
                                    }
                                    Ok((_code, None)) => {}
                                    Err(e) => {
                                        let diag = e.diagnostic();
                                        env_clone.record_stage_failure(diag.clone());
                                        let _ =
                                            out_tx.send(PipelinePayload::diagnostic(diag)).await;
                                    }
                                }
                            });
                        } else if let Some(def) = user_fn {
                            spawn_stage!(async move {
                                // The body writes through an unbounded channel
                                // feeding a forwarder, so a command never blocks
                                // on the bounded stage channel mid-body.
                                let (body_tx, mut body_rx) = tokio::sync::mpsc::unbounded_channel();
                                let forward = {
                                    let out_tx = out_tx.clone();
                                    tokio::spawn(async move {
                                        while let Some(payload) = body_rx.recv().await {
                                            if out_tx.send(payload).await.is_err() {
                                                break;
                                            }
                                        }
                                    })
                                };
                                let mut caller = env_clone.clone();
                                caller.output = Some(body_tx);
                                let call =
                                    crate::function::call(&name, &def, evaluated_args, &caller)
                                        .await;
                                // Close the body's sink and let the forwarder
                                // flush, so no output is lost or reordered.
                                drop(caller);
                                let _ = forward.await;
                                match call {
                                    Ok(crate::function::Call {
                                        end: crate::function::CallEnd::Exit(code),
                                        ..
                                    }) => {
                                        // `exit` inside a function ends the
                                        // script: record it for the driver.
                                        *env_clone.job_control.exit_request.lock() =
                                            Some(crate::job_control::ExitRequest::Code(code));
                                    }
                                    Ok(crate::function::Call {
                                        end: crate::function::CallEnd::Interrupted,
                                        ..
                                    }) => {
                                        return;
                                    }
                                    Ok(crate::function::Call {
                                        end: crate::function::CallEnd::Value(value),
                                        status,
                                    }) => {
                                        // A captured call also yields its value; a
                                        // bare call produces only the body's
                                        // output. Null or an empty list is no
                                        // value: it would reach the caller as a
                                        // blank line.
                                        if env_clone.is_captured
                                            && let Some(v) = value
                                            && v != Val::Null
                                            && !matches!(&v, Val::List(items) if items.is_empty())
                                        {
                                            let _ = out_tx
                                                .send(PipelinePayload::Data(Arc::new(v)))
                                                .await;
                                        }
                                        env_clone.record_stage_status(status);
                                    }
                                    Err(diag) => {
                                        env_clone.record_stage_failure(diag.clone());
                                        let _ =
                                            out_tx.send(PipelinePayload::diagnostic(diag)).await;
                                    }
                                }
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if !builtin_declines
                            && let Some(handler) = env_clone.get_async_builtin(&name)
                        {
                            let handler_span = if span.is_empty() {
                                None
                            } else {
                                Some(span.clone())
                            };
                            let stage_cancel = cancel_rx.clone();
                            let cancel = cancel_tx.clone();
                            spawn_stage!(async move {
                                if *stage_cancel.borrow() {
                                    return;
                                }
                                match handler(
                                    current_rx,
                                    evaluated_args,
                                    env_clone.clone(),
                                    out_tx.clone(),
                                    handler_span,
                                )
                                .await
                                {
                                    Ok(()) => env_clone.complete_stage_success(),
                                    Err(e) => {
                                        let diag = e;
                                        if matches!(
                                            diag.class(),
                                            fshell_core::diagnostic::FailureClass::Engine
                                        ) {
                                            let _ = cancel.send(true);
                                        }
                                        env_clone.record_stage_failure(diag.clone());
                                        if !crate::is_condition_false_diag(&diag) {
                                            let _ = out_tx
                                                .send(PipelinePayload::diagnostic(diag))
                                                .await;
                                        }
                                    }
                                }
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if !builtin_declines
                            && let Some(handler) = env_clone.get_builtin(&name)
                        {
                            let handler_span = if span.is_empty() {
                                None
                            } else {
                                Some(span.clone())
                            };
                            let stage_cancel = cancel_rx.clone();
                            let cancel = cancel_tx.clone();
                            spawn_blocking_stage!(move || {
                                if *stage_cancel.borrow() {
                                    return;
                                }
                                match handler(
                                    current_rx,
                                    evaluated_args,
                                    &env_clone,
                                    out_tx.clone(),
                                    handler_span,
                                ) {
                                    Ok(()) => env_clone.complete_stage_success(),
                                    Err(e) => {
                                        let diag = e;
                                        if matches!(
                                            diag.class(),
                                            fshell_core::diagnostic::FailureClass::Engine
                                        ) {
                                            let _ = cancel.send(true);
                                        }
                                        env_clone.record_stage_failure(diag.clone());
                                        if !crate::is_condition_false_diag(&diag) {
                                            let _ = out_tx
                                                .blocking_send(PipelinePayload::diagnostic(diag));
                                        }
                                    }
                                }
                                // Restore inline env vars
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if let Some(fallback) = env_clone.get_async_fallback_handler() {
                            let handler_span = if span.is_empty() {
                                None
                            } else {
                                Some(span.clone())
                            };
                            let stage_cancel = cancel_rx.clone();
                            let cancel = cancel_tx.clone();
                            spawn_stage!(async move {
                                if *stage_cancel.borrow() {
                                    return;
                                }
                                let has_next = !is_last;
                                if let Err(e) = fallback(
                                    &name,
                                    evaluated_args,
                                    current_rx,
                                    env_clone.clone(),
                                    out_tx.clone(),
                                    has_next,
                                    handler_span,
                                )
                                .await
                                {
                                    let diag = e;
                                    // A command that could not be found is a *reported*
                                    // failure: POSIX keeps running the rest of the
                                    // pipeline and lets its last stage decide the
                                    // status, so only an engine-level failure stops it.
                                    if matches!(
                                        diag.class(),
                                        fshell_core::diagnostic::FailureClass::Engine
                                    ) {
                                        let _ = cancel.send(true);
                                    }
                                    env_clone.report_stage_error_code(
                                        diag.class().status().map_or(1, i64::from),
                                    );
                                    env_clone.record_stage_failure(diag.clone());
                                    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                                }
                                // Async fallbacks own stage completion, including
                                // process I/O draining. Restore inline variables
                                // only after that completion boundary.
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if let Some(fallback) = env_clone.get_fallback_handler() {
                            let handler_span = if span.is_empty() {
                                None
                            } else {
                                Some(span.clone())
                            };
                            let stage_cancel = cancel_rx.clone();
                            spawn_blocking_stage!(move || {
                                if *stage_cancel.borrow() {
                                    return;
                                }
                                let has_next = !is_last;
                                if let Err(e) = fallback(
                                    &name,
                                    evaluated_args,
                                    current_rx,
                                    &env_clone,
                                    out_tx.clone(),
                                    has_next,
                                    handler_span,
                                ) {
                                    let diag = e;
                                    env_clone.report_stage_error_code(
                                        diag.class().status().map_or(1, i64::from),
                                    );
                                    env_clone.record_stage_failure(diag.clone());
                                    let _ = out_tx.blocking_send(PipelinePayload::diagnostic(diag));
                                }
                                // Restore inline env vars
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else {
                            return Err(Diagnostic::command_not_found(&name, Some(span.clone())));
                        }
                    }
                }
            }
            PipelineStage::Filter { condition } => {
                let _stage_cancel = cancel_rx.clone();
                let needed = record_names(&condition);
                let compiled = crate::row::RowExpr::compile(&condition);
                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        // Clone env once and reuse across items to avoid per-item Arc batching
                        let mut sub_env = env_clone.clone();
                        // Enclosing locals (function parameters, outer loop vars) must
                        // stay visible inside the stage.
                        let base_locals = env_clone.local_vars.clone();
                        while let Some(payload) = rx.recv().await {
                            let cancelled =
                                env_clone.pipeline_cancelled() || *_stage_cancel.borrow();
                            match payload {
                                PipelinePayload::Data(_) if cancelled => continue,
                                PipelinePayload::Data(val_arc) => {
                                    let outcome = if let Val::Map(map) = &*val_arc {
                                        // A referenced identifier is a "column" when it is
                                        // neither a map field nor resolvable from the
                                        // enclosing scope. A record missing such a column
                                        // cannot satisfy the predicate, so drop it instead
                                        // of failing the whole stage.
                                        let missing_column = needed.iter().any(|(name, key)| {
                                            !map.contains_key(key)
                                                && !binds_outside_record(&env_clone, name)
                                        });
                                        if missing_column {
                                            continue;
                                        }
                                        match &compiled {
                                            Some(predicate) => predicate.eval(map, &env_clone),
                                            None => {
                                                sub_env.scope.local_vars = Some(record_scope(
                                                    record_frame(map, &needed),
                                                    base_locals.as_ref(),
                                                ));
                                                eval_expr(&condition, &sub_env).await
                                            }
                                        }
                                    } else {
                                        sub_env.scope.local_vars = base_locals.clone();
                                        eval_expr(&condition, &sub_env).await
                                    };
                                    match outcome {
                                        Ok(Val::Bool(true)) => {
                                            let _ =
                                                out_tx.send(PipelinePayload::Data(val_arc)).await;
                                        }
                                        Ok(Val::Bool(false)) => {}
                                        Ok(other) => {
                                            // A predicate must be Bool. Silently
                                            // dropping the item (as before) hid
                                            // genuine mistakes; `if` already errors.
                                            let diag = fshell_core::Diagnostic::for_code(
                                                fshell_core::diagnostic::ErrorCode::TypeError,
                                                format!(
                                                    "filter predicate must evaluate to Bool, got {}",
                                                    other.type_name()
                                                ),
                                            );
                                            report_stage_diagnostic(&env_clone, &out_tx, diag)
                                                .await;
                                            break;
                                        }
                                        Err(e) => {
                                            report_stage_diagnostic(&env_clone, &out_tx, e).await;
                                            break;
                                        }
                                    }
                                }
                                PipelinePayload::Bytes(_) => {
                                    report_unconverted_input(&env_clone, &out_tx, "filter").await;
                                    break;
                                }
                                PipelinePayload::Control(d) => {
                                    let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Map { projections } => {
                let needed = projections
                    .iter()
                    .flat_map(referenced_idents)
                    .collect::<FxHashSet<_>>()
                    .into_iter()
                    .map(|name| {
                        let key = ustr(&name);
                        (name, key)
                    })
                    .collect::<Vec<_>>();
                let columns: Vec<ustr::Ustr> = projections
                    .iter()
                    .enumerate()
                    .map(|(index, projection)| ustr(&projection_column(projection, index)))
                    .collect();
                let compiled: Option<Vec<crate::row::RowExpr>> = projections
                    .iter()
                    .map(crate::row::RowExpr::compile_projection)
                    .collect();
                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        // Clone env once and reuse across items to avoid per-item Arc batching
                        let mut sub_env = env_clone.clone();
                        let base_locals = env_clone.local_vars.clone();
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(val_arc) => {
                                    let Val::Map(map) = &*val_arc else {
                                        let diag = fshell_core::Diagnostic::for_code(
                                            fshell_core::diagnostic::ErrorCode::NotARecord,
                                            format!(
                                                "map: a {} value is not a record",
                                                val_arc.type_name()
                                            ),
                                        )
                                        .with_help(
                                            "`map` names fields, so its input must be records; \
                                             parse text before it, e.g. `| @json`",
                                        );
                                        report_stage_diagnostic(&env_clone, &out_tx, diag).await;
                                        break;
                                    };
                                    sub_env.scope.local_vars = if needed.is_empty() {
                                        base_locals.clone()
                                    } else {
                                        Some(record_scope(
                                            record_frame(map, &needed),
                                            base_locals.as_ref(),
                                        ))
                                    };
                                    let mut row = indexmap::IndexMap::with_capacity_and_hasher(
                                        columns.len(),
                                        fxhash::FxBuildHasher::default(),
                                    );
                                    let mut err = None;
                                    if let Some(compiled) = &compiled {
                                        for (column, projection) in columns.iter().zip(compiled) {
                                            match projection.eval(map, &env_clone) {
                                                Ok(val) => {
                                                    row.insert(*column, val);
                                                }
                                                Err(e) => {
                                                    err = Some(e);
                                                    break;
                                                }
                                            }
                                        }
                                    } else {
                                        for (column, projection) in columns.iter().zip(&projections)
                                        {
                                            match eval_expr(projection, &sub_env).await {
                                                Ok(val) => {
                                                    row.insert(*column, val);
                                                }
                                                Err(e) => {
                                                    err = Some(e);
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                    if let Some(e) = err {
                                        report_stage_diagnostic(&env_clone, &out_tx, e).await;
                                        break;
                                    } else {
                                        let _ = out_tx
                                            .send(PipelinePayload::Data(Arc::new(Val::Map(row))))
                                            .await;
                                    }
                                }
                                PipelinePayload::Control(d) => {
                                    let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                }
                                PipelinePayload::Bytes(_) => {
                                    report_unconverted_input(&env_clone, &out_tx, "map").await;
                                    break;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Sort {
                column,
                descending,
                span,
            } => {
                let sort_max_items = env.options.read().sort_max_items;
                spawn_stage!(async move {
                    let Some(mut rx) = current_rx else {
                        return;
                    };
                    let mut items = Vec::new();
                    while let Some(payload) = rx.recv().await {
                        if env_clone.pipeline_cancelled() {
                            return;
                        }
                        match payload {
                            PipelinePayload::Data(val_arc) => items.push(val_arc),
                            PipelinePayload::Bytes(_) => {
                                report_unconverted_input(&env_clone, &out_tx, "sort").await;
                                break;
                            }
                            PipelinePayload::Control(d) => {
                                let _ = out_tx.send(PipelinePayload::Control(d)).await;
                            }
                        }
                        // A sort emits nothing until it has seen every item, so
                        // past the limit no correct output is possible: fail
                        // rather than pass off a sorted prefix as the result.
                        if items.len() > sort_max_items {
                            let diag = env_clone.record_command_failure(
                                fshell_core::Diagnostic::for_code(
                                    fshell_core::diagnostic::ErrorCode::SortTooManyItems,
                                    format!("sort: too many items (limit {sort_max_items})"),
                                )
                                .with_help("Raise the limit with `config set sort_max_items <n>`"),
                            );
                            let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                            // Drain the input so upstream stages are not blocked.
                            while rx.recv().await.is_some() {}
                            return;
                        }
                    }
                    // The stage names a field, so every item must be a record;
                    // a line of text has no `size` and sorting it by the field
                    // would silently sort the lines instead. One key lookup per
                    // item, not per comparison.
                    let column = ustr::ustr(&column);
                    let mut keys: Vec<&Val> = Vec::with_capacity(items.len());
                    for item in &items {
                        let Val::Map(map) = &**item else {
                            let diag = fshell_core::Diagnostic::for_code(
                                fshell_core::diagnostic::ErrorCode::NotARecord,
                                format!("sort: a {} value is not a record", item.type_name()),
                            )
                            .with_help(
                                "`sort FIELD` names a field, so its input must be records; \
                                 parse text before it, e.g. `| @json`",
                            )
                            .maybe_with_span(Some(span));
                            report_stage_diagnostic(&env_clone, &out_tx, diag).await;
                            return;
                        };
                        keys.push(map.get(&column).unwrap_or(&Val::Null));
                    }
                    let mut order: Vec<usize> = (0..items.len()).collect();
                    order.sort_by(|&a, &b| {
                        let order = cmp_vals(keys[a], keys[b]);
                        if descending { order.reverse() } else { order }
                    });
                    drop(keys);
                    for index in order {
                        let item = Arc::clone(&items[index]);
                        if out_tx.send(PipelinePayload::Data(item)).await.is_err() {
                            break;
                        }
                    }
                });
            }
            PipelineStage::Mark { pattern } => {
                let use_color = fshell_render::color_enabled(
                    env_clone.options.read().error_color,
                    crate::is_stdout_a_tty(),
                );
                spawn_stage!(async move {
                    let pat_val = match eval_expr(&pattern, &env_clone).await {
                        Ok(Val::String(s)) => s,
                        Ok(other) => other.to_text(),
                        Err(e) => {
                            env_clone.record_stage_failure(e.clone());
                            let _ = out_tx.send(PipelinePayload::diagnostic(e)).await;
                            return;
                        }
                    };
                    // Same pattern semantics as `grep`: regex, else substring.
                    let pattern_re = regex::Regex::new(&pat_val).ok();
                    let matches = |text: &str| match &pattern_re {
                        Some(re) => re.is_match(text),
                        None => text.contains(&pat_val),
                    };
                    if let Some(mut rx) = current_rx {
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(val_arc) => {
                                    // Only textual values are annotated; structured
                                    // records pass through unchanged so `mark` does
                                    // not destroy their structure for later stages.
                                    if let Val::String(s) = &*val_arc
                                        && matches(s)
                                    {
                                        let annotated = if use_color {
                                            format!("\x1b[32m> {}\x1b[0m", s)
                                        } else {
                                            format!("> {}", s)
                                        };
                                        let _ = out_tx
                                            .send(PipelinePayload::Data(Arc::new(Val::String(
                                                annotated,
                                            ))))
                                            .await;
                                        continue;
                                    }
                                    let _ = out_tx.send(PipelinePayload::Data(val_arc)).await;
                                }
                                PipelinePayload::Bytes(_) => {
                                    report_unconverted_input(&env_clone, &out_tx, "mark").await;
                                    break;
                                }
                                PipelinePayload::Control(d) => {
                                    let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Count => {
                spawn_stage!(async move {
                    let mut count = 0i64;
                    if let Some(mut rx) = current_rx {
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(_) => {
                                    count += 1;
                                }
                                PipelinePayload::Bytes(_) => {
                                    report_unconverted_input(&env_clone, &out_tx, "count").await;
                                    break;
                                }
                                PipelinePayload::Control(d) => {
                                    let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                }
                            }
                        }
                    }
                    // `count` always emits a single integer, even with no upstream.
                    let _ = out_tx
                        .send(PipelinePayload::Data(Arc::new(Val::Int(count))))
                        .await;
                });
            }
            PipelineStage::Limit { amount } => {
                let limit_val = eval_expr(&amount, &env_clone).await?;
                let limit_count = match limit_val {
                    Val::Int(i) if i >= 0 => i as usize,
                    other => {
                        return Err(EngineError::PipelineError {
                            message: format!(
                                "limit amount must be a positive integer, got {:?}",
                                other
                            ),
                            span: None,
                        }
                        .into());
                    }
                };

                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        let mut yielded = 0;
                        while yielded < limit_count {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            if let Some(payload) = rx.recv().await {
                                match payload {
                                    PipelinePayload::Data(val_arc) => {
                                        if out_tx
                                            .send(PipelinePayload::Data(val_arc))
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                        yielded += 1;
                                    }
                                    PipelinePayload::Bytes(_) => {
                                        report_unconverted_input(&env_clone, &out_tx, "limit")
                                            .await;
                                        break;
                                    }
                                    PipelinePayload::Control(d) => {
                                        if out_tx.send(PipelinePayload::Control(d)).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            } else {
                                break;
                            }
                        }
                    }
                });
            }
            PipelineStage::Traverse { edge_label } => {
                let _stage_cancel = cancel_rx.clone();
                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        while let Some(payload) = rx.recv().await {
                            let cancelled =
                                env_clone.pipeline_cancelled() || *_stage_cancel.borrow();
                            match payload {
                                PipelinePayload::Data(_) if cancelled => continue,
                                PipelinePayload::Data(val_arc) => match &*val_arc {
                                    Val::ObjectGraph { root, graph } => {
                                        let mut sub_env = env_clone.clone();
                                        let mut scoped_vars = sub_env.vars.read().clone();
                                        if let Some(node_data) = graph.nodes.get(root) {
                                            for (k, v) in &node_data.properties {
                                                scoped_vars.insert(k.to_string(), v.clone());
                                            }
                                        }
                                        sub_env.scope.vars = Arc::new(RwLock::new(scoped_vars));

                                        let label_str = match eval_expr(&edge_label, &sub_env).await
                                        {
                                            Ok(Val::String(s)) => s,
                                            Ok(other) => {
                                                let diag = Diagnostic::engine(
                                                    fshell_core::diagnostic::ErrorCode::PipelineError,
                                                    format!(
                                                        "traverse edge label must evaluate to a string, got {:?}",
                                                        other
                                                    ),
                                                );
                                                env_clone.record_stage_failure(diag.clone());
                                                let _ = out_tx
                                                    .send(PipelinePayload::diagnostic(diag))
                                                    .await;
                                                break;
                                            }
                                            Err(e) => {
                                                env_clone.record_stage_failure(e.clone());
                                                let _ = out_tx
                                                    .send(PipelinePayload::diagnostic(e))
                                                    .await;
                                                break;
                                            }
                                        };

                                        if let Some(edges) = graph.edges.get(root) {
                                            let ustr_label = ustr::ustr(&label_str);
                                            for edge in edges {
                                                if edge.label == ustr_label {
                                                    let _ = out_tx
                                                        .send(PipelinePayload::Data(Arc::new(
                                                            Val::ObjectGraph {
                                                                root: edge.target,
                                                                graph: graph.clone(),
                                                            },
                                                        )))
                                                        .await;
                                                }
                                            }
                                        }
                                    }
                                    _ => {
                                        let diag = Diagnostic::engine(
                                            fshell_core::diagnostic::ErrorCode::PipelineError,
                                            "traverse operator requires ObjectGraph inputs",
                                        );
                                        env_clone.record_stage_failure(diag.clone());
                                        let _ =
                                            out_tx.send(PipelinePayload::diagnostic(diag)).await;
                                        break;
                                    }
                                },
                                PipelinePayload::Bytes(_) if cancelled => continue,
                                PipelinePayload::Bytes(_) => {
                                    report_unconverted_input(&env_clone, &out_tx, "traverse").await;
                                    break;
                                }
                                PipelinePayload::Control(d) => {
                                    let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::BoundaryOperator { format } => match format {
                SerializationFormat::Json => {
                    crate::eval::run_json_boundary(current_rx, out_tx, &env_clone)
                }
                // YAML/MessagePack carry a plain data representation (the same
                // shape `@json` uses), not the internal `{type, value}` envelope,
                // so the output interoperates with external tools.
                SerializationFormat::Yaml => run_document_boundary(
                    current_rx,
                    out_tx,
                    &env_clone,
                    decode_yaml_documents,
                    |v| {
                        serde_yaml::to_string(&val_to_json_value(&v))
                            .map(|s| PipelinePayload::Data(Arc::new(Val::String(s))))
                            .map_err(|e| format!("YAML serialize error: {}", e))
                    },
                ),
                SerializationFormat::MsgPack => run_boundary_operator(
                    current_rx,
                    out_tx,
                    &env_clone,
                    |s| {
                        rmp_serde::from_slice::<serde_json::Value>(s.as_bytes())
                            .map(json_value_to_val)
                            .map_err(|e| format!("MsgPack parse error: {}", e))
                    },
                    |b| {
                        rmp_serde::from_slice::<serde_json::Value>(b)
                            .map(json_value_to_val)
                            .map_err(|e| format!("MsgPack parse error: {}", e))
                    },
                    |v| {
                        rmp_serde::to_vec(&val_to_json_value(&v))
                            .map(|b| PipelinePayload::Data(Arc::new(Val::Blob(b))))
                            .map_err(|e| format!("MsgPack serialize error: {}", e))
                    },
                ),
                SerializationFormat::Text => run_boundary_operator(
                    current_rx,
                    out_tx,
                    &env_clone,
                    |s| Ok(Val::String(s.to_string())),
                    |b| Ok(Val::String(String::from_utf8_lossy(b).into_owned())),
                    |v| Ok(PipelinePayload::Data(Arc::new(Val::String(v.to_text())))),
                ),
                SerializationFormat::Csv => {
                    let encoder = Mutex::new(crate::csv::Encoder::default());
                    run_document_boundary(
                        current_rx,
                        out_tx,
                        &env_clone,
                        |document| Ok(crate::csv::decode(document)),
                        move |val: Val| {
                            let mut encoder = encoder.lock();
                            let text = match val {
                                Val::Map(record) => encoder.record(&record),
                                Val::List(items) => {
                                    let mut lines = Vec::with_capacity(items.len());
                                    for item in items {
                                        let Val::Map(record) = item else {
                                            return Err(format!(
                                                "@csv: expected all list items to be Map, got {}",
                                                item.type_name()
                                            ));
                                        };
                                        lines.push(encoder.record(&record));
                                    }
                                    lines.join("\n")
                                }
                                other => {
                                    return Err(format!(
                                        "@csv: expected Map or List, got {}",
                                        other.type_name()
                                    ));
                                }
                            };
                            Ok(PipelinePayload::Data(Arc::new(Val::String(text))))
                        },
                    );
                }
                SerializationFormat::Table => {
                    spawn_stage!(async move {
                        let mut items: Vec<Val> = Vec::new();
                        if let Some(mut rx) = current_rx {
                            while let Some(payload) = rx.recv().await {
                                match payload {
                                    PipelinePayload::Data(val) => {
                                        if items.len() < 100_000 {
                                            match Arc::try_unwrap(val) {
                                                Ok(v) => items.push(v),
                                                Err(arc) => items.push((*arc).clone()),
                                            }
                                        }
                                    }
                                    PipelinePayload::Bytes(b) => {
                                        // Boundary conversion: raw bytes -> line-split string Vals.
                                        forward_bytes_as_lines(&out_tx, &b).await;
                                    }
                                    PipelinePayload::Control(d) => {
                                        let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                    }
                                }
                            }
                        }
                        if items.len() >= 100_000 {
                            eprintln!("warning: @table capped at 100,000 records");
                        }
                        let mut rendered = render_table(&items, table_width_bound(&env_clone));
                        if items.len() >= 100_000 {
                            rendered.push_str(
                                "\n[warning: @table output truncated at 100,000 records]\n",
                            );
                        }
                        let _ = out_tx
                            .send(PipelinePayload::Data(Arc::new(Val::String(rendered))))
                            .await;
                    });
                }
                SerializationFormat::Bar => {
                    spawn_stage!(async move {
                        let mut items: Vec<Val> = Vec::new();
                        if let Some(mut rx) = current_rx {
                            while let Some(payload) = rx.recv().await {
                                match payload {
                                    PipelinePayload::Data(val) => {
                                        if items.len() < 100_000 {
                                            match Arc::try_unwrap(val) {
                                                Ok(v) => items.push(v),
                                                Err(arc) => items.push((*arc).clone()),
                                            }
                                        }
                                    }
                                    PipelinePayload::Bytes(b) => {
                                        // Boundary conversion: raw bytes -> line-split string Vals.
                                        forward_bytes_as_lines(&out_tx, &b).await;
                                    }
                                    PipelinePayload::Control(d) => {
                                        let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                    }
                                }
                            }
                        }
                        if items.len() >= 100_000 {
                            eprintln!("warning: @bar capped at 100,000 records");
                        }
                        let mut rendered = render_bar_chart(&items);
                        if items.len() >= 100_000 {
                            rendered.push_str(
                                "\n[warning: @bar output truncated at 100,000 records]\n",
                            );
                        }
                        let _ = out_tx
                            .send(PipelinePayload::Data(Arc::new(Val::String(rendered))))
                            .await;
                    });
                }
                SerializationFormat::Inspect => {
                    let env_for_inspect = env_clone.clone();
                    spawn_stage!(async move {
                        let mut items: Vec<Val> = Vec::new();
                        if let Some(mut rx) = current_rx {
                            while let Some(payload) = rx.recv().await {
                                if env_for_inspect.pipeline_cancelled() {
                                    break;
                                }
                                match payload {
                                    PipelinePayload::Data(val) => {
                                        if items.len() < 100_000 {
                                            match Arc::try_unwrap(val) {
                                                Ok(v) => items.push(v),
                                                Err(arc) => items.push((*arc).clone()),
                                            }
                                        }
                                    }
                                    PipelinePayload::Bytes(b) => {
                                        forward_bytes_as_lines(&out_tx, &b).await;
                                    }
                                    PipelinePayload::Control(d) => {
                                        let _ = out_tx.send(PipelinePayload::Control(d)).await;
                                    }
                                }
                            }
                        }
                        if let Some(async_handler) = env_for_inspect
                            .get_async_builtin("inspect")
                            .or_else(|| env_for_inspect.get_async_builtin("explore"))
                        {
                            if let Err(e) = (async_handler)(
                                None,
                                vec![Val::List(items)],
                                env_for_inspect.clone(),
                                out_tx,
                                None,
                            )
                            .await
                            {
                                crate::render_stage_diag(&env_for_inspect, &e);
                                env_for_inspect.record_stage_failure(e);
                            }
                        } else if let Some(handler) = env_for_inspect
                            .get_builtin("inspect")
                            .or_else(|| env_for_inspect.get_builtin("explore"))
                        {
                            if let Err(e) = (handler)(
                                None,
                                vec![Val::List(items)],
                                &env_for_inspect,
                                out_tx,
                                None,
                            ) {
                                crate::render_stage_diag(&env_for_inspect, &e);
                                env_for_inspect.record_stage_failure(e);
                            }
                        } else {
                            let rendered =
                                render_table(&items, table_width_bound(&env_for_inspect));
                            let _ = out_tx
                                .send(PipelinePayload::Data(Arc::new(Val::String(rendered))))
                                .await;
                        }
                    });
                }
            },
            PipelineStage::FdRedirect { src_fd, dst_fd } => {
                // Handle fd-to-fd redirection (e.g., `2>&1` means stderr -> stdout).
                // In fshell's pipeline model, this means merging the two payload channels.
                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(val_arc) => {
                                    if src_fd == 2 && dst_fd == 1 {
                                        // 2>&1: stderr goes to stdout -> forward Structured as Data
                                        let _ = out_tx.send(PipelinePayload::Data(val_arc)).await;
                                    } else if src_fd == 1 && dst_fd == 2 {
                                        // 1>&2: stdout goes to stderr -> rerouted bytes
                                        // are stream content, not a diagnostic.
                                        let _ = out_tx
                                            .send(PipelinePayload::stderr_text(val_arc.to_text()))
                                            .await;
                                    } else if dst_fd == -1 {
                                        // N>&-: close fd N -> drop the payload silently
                                    } else {
                                        // Default forward
                                        let _ = out_tx.send(PipelinePayload::Data(val_arc)).await;
                                    }
                                }
                                PipelinePayload::Bytes(b) => {
                                    if src_fd == 1 && dst_fd == 2 {
                                        let _ = out_tx.send(PipelinePayload::stderr_bytes(b)).await;
                                    } else if dst_fd == -1 {
                                        // N>&-: close fd N -> drop the payload silently
                                    } else {
                                        let _ = out_tx.send(PipelinePayload::Bytes(b)).await;
                                    }
                                }
                                PipelinePayload::Control(control) => {
                                    if src_fd == 2 && dst_fd == 1 {
                                        // `2>&1`: stderr joins stdout as data, so
                                        // downstream stages actually see it.
                                        if !control_suppressed(&control, &env_clone) {
                                            let settings = env_clone.render_settings();
                                            let destination = if env_clone.is_last_stage
                                                && !env_clone.is_captured
                                                && env_clone.output.is_none()
                                            {
                                                fshell_render::Destination::Stdout
                                            } else {
                                                fshell_render::Destination::Buffer
                                            };
                                            let _ = out_tx
                                                .send(control_as_data(
                                                    control,
                                                    settings,
                                                    destination,
                                                    &env_clone,
                                                ))
                                                .await;
                                        }
                                    } else if dst_fd == -1 {
                                        // N>&-: close fd N -> drop
                                    } else {
                                        let _ =
                                            out_tx.send(PipelinePayload::Control(control)).await;
                                    }
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Write {
                path,
                append,
                redirect_stdout,
                redirect_stderr,
            } => {
                // Evaluate path expression eagerly, before consumer spawn.
                let path_val = match eval_expr(&path, &env_clone).await {
                    Ok(Val::String(s)) => s,
                    Ok(other) => {
                        let diag = Diagnostic::engine(
                            fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                            format!("redirect target must be a string path, got {other:?}"),
                        );
                        env_clone.record_stage_failure(diag.clone());
                        let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        continue;
                    }
                    Err(e) => {
                        let diag = Diagnostic::engine(
                            fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                            format!("redirect path evaluation error: {}", e.message()),
                        );
                        env_clone.record_stage_failure(diag.clone());
                        let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        continue;
                    }
                };
                let path_buf = env_clone.resolve_path(&path_val);
                if let Err(e) = env_clone
                    .enforce_capability("write_redirect", CapAction::WriteFile(path_buf.clone()))
                {
                    let diag = e.diagnostic();
                    env_clone.record_stage_failure(diag.clone());
                    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                    continue;
                }
                let noclobber = env_clone.options.read().noclobber;
                let is_dev_null = path_val == "/dev/null"
                    || path_val.ends_with('/') && path_val.trim_end_matches('/') == "/dev/null";
                if noclobber && !append && !is_dev_null && path_buf.exists() {
                    let diag = Diagnostic::engine(
                        fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                        format!("noclobber: file '{path_val}' already exists"),
                    );
                    env_clone.record_stage_failure(diag.clone());
                    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                    continue;
                }
                if let Err(e) = crate::undo::preserve(&path_buf, undo_write(append)) {
                    let diag = Diagnostic::engine(
                        fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                        undo_failure(&path_val, &e),
                    );
                    env_clone.record_stage_failure(diag.clone());
                    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                    continue;
                }
                spawn_stage!(async move {
                    let mut opts = OpenOptions::new();
                    opts.write(true).create(true);
                    if append {
                        opts.append(true);
                    } else {
                        opts.truncate(true);
                    }
                    let mut file = match opts.open(&path_buf).await {
                        Ok(f) => f,
                        Err(e) => {
                            // A destination that cannot be written is a
                            // command-level failure, so the statement continues with
                            // status 1 rather than unwinding.
                            let diag = Diagnostic::for_code(
                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                format!("{path_val}: {}", fshell_core::diagnostic::os_message(&e)),
                            );
                            env_clone.record_stage_failure(diag.clone());
                            let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                            return;
                        }
                    };
                    if let Some(mut rx) = current_rx {
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(val) => {
                                    if redirect_stdout {
                                        let bytes = crate::record_bytes(&val);
                                        if let Err(e) = file.write_all(&bytes).await {
                                            let diag = Diagnostic::for_code(
                                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                                format!("redirect write error: {e}"),
                                            );
                                            env_clone.record_stage_failure(diag.clone());
                                            let _ = out_tx
                                                .send(PipelinePayload::diagnostic(diag))
                                                .await;
                                            return;
                                        }
                                    } else {
                                        let _ = out_tx.send(PipelinePayload::Data(val)).await;
                                    }
                                }
                                PipelinePayload::Bytes(b) => {
                                    if redirect_stdout {
                                        if let Err(e) = file.write_all(&b).await {
                                            let diag = Diagnostic::for_code(
                                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                                format!("redirect write error: {e}"),
                                            );
                                            env_clone.record_stage_failure(diag.clone());
                                            let _ = out_tx
                                                .send(PipelinePayload::diagnostic(diag))
                                                .await;
                                            return;
                                        }
                                    } else {
                                        let _ = out_tx.send(PipelinePayload::Bytes(b)).await;
                                    }
                                }
                                PipelinePayload::Control(control) => {
                                    if redirect_stderr {
                                        let settings = env_clone.render_settings();
                                        if let Err(e) =
                                            write_control(&mut file, &control, settings, &env_clone)
                                                .await
                                        {
                                            let diag = Diagnostic::for_code(
                                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                                format!("redirect write error: {e}"),
                                            );
                                            env_clone.record_stage_failure(diag.clone());
                                            let _ = out_tx
                                                .send(PipelinePayload::diagnostic(diag))
                                                .await;
                                            return;
                                        }
                                    } else {
                                        let _ =
                                            out_tx.send(PipelinePayload::Control(control)).await;
                                    }
                                }
                            }
                        }
                    }
                    let _ = file.flush().await;
                });
            }
            PipelineStage::Read { path } => {
                let path_val = match eval_expr(&path, &env_clone).await {
                    Ok(Val::String(s)) => s,
                    Ok(other) => {
                        let diag = Diagnostic::for_code(
                            fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                            format!("input redirect target must be a string path, got {other:?}"),
                        );
                        env_clone.record_stage_failure(diag.clone());
                        let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        continue;
                    }
                    Err(e) => {
                        let diag = Diagnostic::for_code(
                            fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                            format!("input redirect path evaluation error: {}", e.message()),
                        );
                        env_clone.record_stage_failure(diag.clone());
                        let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        continue;
                    }
                };

                let path_str = if path_val == "~" {
                    env_clone.home_dir().to_string_lossy().into_owned()
                } else if let Some(rest) = path_val.strip_prefix("~/") {
                    env_clone
                        .home_dir()
                        .join(rest)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    path_val
                };
                let path_buf = env_clone.resolve_path(&path_str);
                if let Err(e) = env_clone
                    .enforce_capability("read_redirect", CapAction::ReadFile(path_buf.clone()))
                {
                    let diag = e.diagnostic();
                    env_clone.record_stage_failure(diag.clone());
                    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                    continue;
                }

                let is_dev_null = path_str == "/dev/null"
                    || (path_str.ends_with('/') && path_str.trim_end_matches('/') == "/dev/null");
                if is_dev_null {
                    current_rx = Some(stage_rx);
                    continue;
                }

                spawn_stage!(async move {
                    use tokio::io::AsyncReadExt;
                    match tokio::fs::File::open(&path_buf).await {
                        // A file is the bytes it holds; the stage it feeds gets
                        // the representation its contract asks the edge for.
                        Ok(mut file) => {
                            let mut buf = vec![0u8; 64 * 1024];
                            loop {
                                let n = match file.read(&mut buf).await {
                                    Ok(0) | Err(_) => break,
                                    Ok(n) => n,
                                };
                                if env_clone.pipeline_cancelled() {
                                    break;
                                }
                                if crate::send_with_backpressure(
                                    &env_clone,
                                    &out_tx,
                                    PipelinePayload::Bytes(buf[..n].to_vec().into()),
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                            }
                        }
                        Err(e) => {
                            // A redirection that cannot be performed is a
                            // command-level failure (POSIX status 1), not an engine
                            // error: the statement carries on with that status.
                            let diag = Diagnostic::for_code(
                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                format!("{path_str}: {}", fshell_core::diagnostic::os_message(&e)),
                            );
                            env_clone.record_stage_failure(diag.clone());
                            let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        }
                    }
                });
            }
            PipelineStage::Heredoc { content, .. } => {
                let heredoc_val = match eval_expr(&content, &env_clone).await {
                    Ok(v) => v,
                    Err(e) => {
                        let message = e.message().to_string();
                        let diag = e.with_message(format!("heredoc evaluation error: {message}"));
                        env_clone.record_stage_failure(diag.clone());
                        let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        current_rx = Some(stage_rx);
                        continue;
                    }
                };
                let text = match heredoc_val {
                    Val::String(s) => s,
                    other => other.to_text(),
                };
                // A here-document is the bytes it holds, to the command that
                // reads them; a stage that reads records decodes them.
                spawn_stage!(async move {
                    let _ = crate::send_with_backpressure(
                        &env_clone,
                        &out_tx,
                        PipelinePayload::Bytes(text.into_bytes().into()),
                    )
                    .await;
                });
            }
            PipelineStage::HereString { content } => {
                let hs_val = match eval_expr(&content, &env_clone).await {
                    Ok(v) => v,
                    Err(e) => {
                        let message = e.message().to_string();
                        let diag =
                            e.with_message(format!("here-string evaluation error: {message}"));
                        env_clone.record_stage_failure(diag.clone());
                        let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
                        current_rx = Some(stage_rx);
                        continue;
                    }
                };
                let mut text = match hs_val {
                    Val::String(s) => s,
                    other => other.to_text(),
                };
                // A here-string is its text and one trailing newline, exactly
                // as a POSIX shell hands it to the command's standard input.
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                spawn_stage!(async move {
                    let _ = crate::send_with_backpressure(
                        &env_clone,
                        &out_tx,
                        PipelinePayload::Bytes(text.into_bytes().into()),
                    )
                    .await;
                });
            }
        }
        // This stage's output reaches the next consumer as data only: control
        // payloads are forked onto the control channel here, before anything
        // downstream can consume or drop them. Redirection still decides where
        // that text goes, at the route stage, but never whether the failure
        // happened.
        if !is_last {
            let (data_tx, data_rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
            if stage_is_output_route {
                // The route already consumed everything upstream could report.
                // Its own diagnostics go to the statement boundary; cloning the
                // control channel here would make the route wait for a sender it
                // is itself keeping alive.
                let boundary_tx = tx.clone();
                spawn_stage!(async move {
                    while let Some(payload) = stage_rx.recv().await {
                        let sent = match payload {
                            PipelinePayload::Control(diag) => {
                                boundary_tx.send(PipelinePayload::Control(diag)).await
                            }
                            data => data_tx.send(data).await,
                        };
                        if sent.is_err() {
                            break;
                        }
                    }
                });
            } else {
                let fork_control_tx = control_tx.clone();
                spawn_stage!(async move {
                    while let Some(payload) = stage_rx.recv().await {
                        let sent = match payload {
                            PipelinePayload::Control(diag) => {
                                fork_control_tx.send(PipelinePayload::Control(diag)).await
                            }
                            data => data_tx.send(data).await,
                        };
                        if sent.is_err() {
                            break;
                        }
                    }
                });
            }
            current_rx = Some(data_rx);
        } else {
            current_rx = Some(stage_rx);
        }
    }

    // The drivers below are the only senders once the loop is done; holding this
    // handle open would keep the diagnostic stream from ever closing, and every
    // consumer of it would wait forever.
    drop(control_tx);

    // No output boundary was planned, so control payloads go to the default
    // destination, the stream the caller drains, which is where a route stage
    // would have sent them anyway.
    if let Some(mut controls) = control_rx {
        let default_tx = tx.clone();
        spawn_stage!(async move {
            while let Some(payload) = controls.recv().await {
                if default_tx.send(payload).await.is_err() {
                    break;
                }
            }
        });
    }
    join_pipeline_stages(stage_tasks, env, pipeline_job.as_ref()).await
}

/// The system's default search directories as macOS's `path_helper` lists
/// them — `/etc/paths`, then every file in `/etc/paths.d` in name order, one
/// directory per line — read directly instead of running it on every start.
fn system_paths() -> Vec<String> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let mut files = vec![std::path::PathBuf::from("/etc/paths")];
    if let Ok(entries) = std::fs::read_dir("/etc/paths.d") {
        let mut listed: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
        listed.sort();
        files.extend(listed);
    }
    files
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok())
        .flat_map(|text| {
            text.lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// Add the conventional tool directories to `PATH` without reordering what the
/// caller already set.
///
/// Enrichment exists so a shell launched without a login environment can still
/// find `cargo` or a Homebrew tool. It must never *shadow* what the caller put on
/// `PATH`: a shell that silently rewrites resolution order breaks sandboxes,
/// stubbed test corpora and anyone who deliberately put a tool first.
fn enrich_path(existing_path: &str) -> String {
    let current_paths: Vec<String> = existing_path
        .split(':')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();

    let mut seen: std::collections::HashSet<String> = current_paths.iter().cloned().collect();
    let mut to_append = Vec::new();

    let home = std::env::var("HOME").ok();

    let mut candidates = Vec::new();
    if let Some(ref h) = home {
        candidates.push(format!("{h}/.local/bin"));
    }
    candidates.push("/opt/homebrew/bin".to_string());
    candidates.push("/opt/homebrew/sbin".to_string());
    candidates.push("/usr/local/bin".to_string());
    candidates.push("/usr/local/sbin".to_string());
    if let Some(ref h) = home {
        candidates.push(format!("{h}/.cargo/bin"));
    }

    for system_path in system_paths() {
        if !candidates.contains(&system_path) {
            candidates.push(system_path);
        }
    }

    for cand in candidates {
        if !seen.contains(&cand) && std::path::Path::new(&cand).is_dir() {
            seen.insert(cand.clone());
            to_append.push(cand);
        }
    }

    if to_append.is_empty() {
        existing_path.to_string()
    } else if existing_path.is_empty() {
        to_append.join(":")
    } else {
        format!("{}:{}", existing_path, to_append.join(":"))
    }
}

/// Populate an Env's `env` variable from the host OS environment.
pub fn populate_env_from_host(env: &Env) {
    env.ensure_env_populated();
    let mut vars = env.vars.write();

    // Expose the most-used env vars as top-level fshell variables for ergonomics.
    // Users can write `echo $HOME` instead of `echo $env.HOME`.
    for key in &["HOME", "USER", "SHELL", "TERM", "PWD", "LANG"] {
        if let Ok(val) = std::env::var(key) {
            vars.insert(key.to_string(), fshell_core::Val::String(val));
        }
    }

    let host_path = std::env::var("PATH").unwrap_or_default();
    let enriched_path = enrich_path(&host_path);
    if let Some(Val::Map(map)) = vars.get_mut("env") {
        map.insert(
            ustr::ustr("PATH"),
            fshell_core::Val::String(enriched_path.clone()),
        );
    }
    vars.insert("PATH".to_string(), fshell_core::Val::String(enriched_path));
    env.is_env_modified.store(true, Ordering::Release);
}

/// Parse and evaluate fshell source text (a script or inline command).
/// Prints results for expression statements in plain text.
pub async fn run_script(input: &str, env: &Env) -> Result<Flow, Diagnostic> {
    run_source(
        input,
        fshell_core::span::SourceFile::command_line(input),
        env,
    )
    .await
}

/// Run source text that came from a file, so diagnostics point into it.
pub async fn run_script_named(input: &str, name: &str, env: &Env) -> Result<Flow, Diagnostic> {
    run_source(input, fshell_core::span::SourceFile::new(name, input), env).await
}

async fn run_source(
    input: &str,
    source: fshell_core::span::SourceFile,
    env: &Env,
) -> Result<Flow, Diagnostic> {
    let invocation = env.begin_invocation();
    let result = run_script_inner(input, std::sync::Arc::new(source), &invocation).await;
    env.finish_invocation(&invocation);
    result
}

async fn run_script_inner(
    input: &str,
    source: std::sync::Arc<fshell_core::span::SourceFile>,
    env: &Env,
) -> Result<Flow, Diagnostic> {
    let mode = env.options.read().interp_mode;
    if mode == crate::frontend::InterpMode::Posix {
        crate::frontend::trace_engine("posix", crate::frontend::reason::EXPLICIT_POSIX);
        return crate::frontend::run_posix(source, env).await;
    }

    let mut parser = Parser::new(input).with_source(std::sync::Arc::clone(&source));
    let parsed = parser.parse_statements();
    let native_intent = parser.saw_native_construct();

    if mode == crate::frontend::InterpMode::Native {
        crate::frontend::trace_engine("native", crate::frontend::reason::EXPLICIT_NATIVE);
        let stmts = parsed.map_err(EngineError::from)?;
        return run_native_statements(&stmts, input, env).await;
    }

    // A native-only construct, or a command only fsh provides, takes input
    // away from the shell engine. Everything else the shell grammar can
    // express belongs to the shell, even when native also accepts it.
    if native_intent
        || parsed
            .as_ref()
            .is_ok_and(|stmts| crate::dispatch::uses_native_command(stmts, env))
    {
        let stmts = parsed.map_err(EngineError::from)?;
        crate::frontend::trace_engine("native", crate::frontend::reason::NATIVE_SAFE);
        return run_native_statements(&stmts, input, env).await;
    }

    // A shell command invoked with a flag only its native specification
    // declares is the native command: the POSIX builtin of the same name
    // rejects the flag, so routing by name alone would lose the feature.
    if parsed
        .as_ref()
        .is_ok_and(|stmts| crate::dispatch::uses_native_extension(stmts, env))
    {
        let stmts = parsed.map_err(EngineError::from)?;
        crate::frontend::trace_engine("native", crate::frontend::reason::NATIVE_EXTENSION);
        return run_native_statements(&stmts, input, env).await;
    }

    if crate::posix_handler().is_some()
        && matches!(
            crate::classify_posix(input),
            Some(crate::PosixSyntax::Complete)
        )
    {
        crate::frontend::trace_engine("posix", crate::frontend::reason::SHELL_SYNTAX);
        return crate::frontend::run_posix(source, env).await;
    }

    // Not valid shell and no native marker: the native grammar owns constructs
    // such as `for x in [1, 2] { ... }`.
    let stmts = parsed.map_err(EngineError::from)?;
    crate::frontend::trace_engine("native", crate::frontend::reason::NATIVE_SYNTAX);
    run_native_statements(&stmts, input, env).await
}

async fn run_native_statements(stmts: &[Stmt], input: &str, env: &Env) -> Result<Flow, Diagnostic> {
    let (noexec, verbose) = {
        let opts = env.options.read();
        (opts.noexec, opts.verbose)
    };
    if verbose {
        eprintln!("{input}");
    }
    if noexec {
        return Ok(Flow::Normal);
    }
    run_statements(stmts, env, Some(input)).await
}

/// Run parsed top-level statements the way a script runs: each statement's
/// status is published, `exit` ends the run, and a stray `break`/`continue`/
/// `return` is an error. `source` is the text they were parsed from, when
/// there is one, for `set -x` and diagnostics.
pub async fn run_statements(
    stmts: &[Stmt],
    env: &Env,
    source: Option<&str>,
) -> Result<Flow, Diagnostic> {
    let input = source.unwrap_or_default();
    for stmt in stmts {
        if let Some(code) = crate::traps::run_pending(env).await? {
            env.set_exit_code(i64::from(code));
            return Ok(Flow::Exit(code));
        }
        let xtrace = env.options.read().xtrace;
        if xtrace {
            let mut current = stmt;
            let mut span_opt = None;
            while let Stmt::Spanned { stmt: inner, span } = current {
                span_opt = Some(span.clone());
                current = inner;
            }
            if let Some(span) = span_opt {
                let start = span.offset();
                let end = start + span.len();
                if end <= input.len() {
                    let cmd_str = &input[start..end];
                    eprintln!("+ {}", cmd_str);
                }
            }
        }
        // Per-statement profiling, mirroring the `source` path in eval.rs:
        // without this, `profile` on `-c`/script runs only ever shows Init
        // rows and command breakdown is impossible.
        let _stmt_guard = crate::profiler::ProfilerState::guard_with(
            &env.profiler,
            crate::profiler::ProfilerCategory::Source,
            || stmt_label(stmt),
        );
        match run_script_stmt(stmt, env).await {
            Err(e) => {
                env.record_diagnostic(&e);
                return Err(e);
            }
            Ok(Flow::Normal) | Ok(Flow::ConditionFalse) => {}
            Ok(Flow::Interrupted) => {
                env.set_exit_code(130);
                return Ok(Flow::Interrupted);
            }
            Ok(flow @ (Flow::Break(_) | Flow::Continue(_) | Flow::Return(..))) => {
                let error = flow
                    .stray_diagnostic("at top level")
                    .expect("break, continue and return are stray at the top level");
                env.record_diagnostic(&error);
                return Err(error);
            }
            Ok(Flow::Exit(code)) => return Ok(Flow::Exit(code)),
        }
    }
    Ok(Flow::Normal)
}

/// Record the same typed diagnostic that the stage sends. The statement's
/// finalizer must retain it even when a capture or redirect owns the output.
async fn report_stage_diagnostic(env: &Env, out_tx: &PipeSender, diag: Diagnostic) {
    env.record_stage_failure(diag.clone());
    let _ = out_tx.send(PipelinePayload::diagnostic(diag)).await;
}

/// A records stage received bytes: the edge into it did not convert, so the
/// plan is wrong rather than the line. Report it instead of reading the bytes
/// as values the stage did not ask for.
async fn report_unconverted_input(env: &Env, out_tx: &PipeSender, stage: &str) {
    let diag = Diagnostic::for_code(
        fshell_core::diagnostic::ErrorCode::PipelinePlan,
        format!("{stage}: a byte stream reached a stage that reads records"),
    )
    .with_help("This is a defect in the shell, not in the line; please report it.");
    report_stage_diagnostic(env, out_tx, diag).await;
}

/// Run a pipeline in statement position: stream its output to stdout, honour a
/// nested `exit` request, and report the pipeline's own status as a `Flow`.
///
/// The top-level statement drivers share this so their pipeline semantics cannot
/// drift. A pipeline here prints output rather than capturing it — capturing
/// would set `is_captured` and silently discard the output.
pub(crate) async fn run_pipeline_statement(
    pipeline: &Pipeline,
    env: &Env,
) -> Result<Flow, Diagnostic> {
    // The pipeline's stages record into this ledger, on a clone so a pipeline
    // nested inside it cannot displace their slots. It is scratch, not `$?`: the
    // committed status survives until the finalizer replaces it, so expansion
    // during this pipeline still reads the previously completed command.
    let outcomes = crate::execution::PipelineOutcomes::new();
    let mut failures: Vec<crate::PipelineFailure> = Vec::new();
    if let Some((name, args, span, def)) = crate::function::called_function(pipeline, env) {
        call_function_statement(name, args, span, &def, env, &outcomes, &mut failures).await;
        return finish_pipeline_statement(env, &outcomes, failures);
    }
    let mut pipeline_env = env.clone();
    pipeline_env.attach_stage(outcomes.clone(), crate::execution::Slot::Boundary);

    let person = crate::presentation::to_person(env);
    // The consecutive records of one table: they are written together so the
    // table's columns and caption cover all of them. A non-record value ends
    // the table it was buffered in.
    let mut rows: Vec<Val> = Vec::new();
    let mut rx = spawn_pipeline_stream(pipeline, &pipeline_env);
    while let Some(payload) = rx.recv().await {
        // With a sink set, the output belongs to the caller (a captured
        // substitution): forward it there instead of writing to stdout.
        if let Some(sink) = &env.output {
            let _ = sink.send(payload);
            continue;
        }
        if person {
            match payload {
                PipelinePayload::Data(value) => {
                    if matches!(&*value, Val::Map(_)) {
                        rows.push(Arc::unwrap_or_clone(value));
                        continue;
                    }
                    write_record_rows(pipeline, &mut rows, env);
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    let _ = crate::presentation::write_value(&mut out, &value, env);
                    let _ = out.flush();
                    drop(out);
                    if let Val::Blob(bytes) = &*value {
                        fshell_tty::mark_cursor_state_unknown_for_stdout_output(bytes);
                    }
                }
                PipelinePayload::Bytes(bytes) => {
                    write_record_rows(pipeline, &mut rows, env);
                    use std::io::Write;
                    fshell_tty::mark_cursor_state_unknown_for_stdout_output(&bytes);
                    let _ = std::io::stdout().write_all(&bytes);
                }
                PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Bytes(bytes))) => {
                    // The table goes out before the report so the two cannot
                    // interleave.
                    write_record_rows(pipeline, &mut rows, env);
                    crate::write_stderr_bytes(&bytes);
                }
                PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Text(text))) => {
                    write_record_rows(pipeline, &mut rows, env);
                    crate::write_stderr_stream(&text);
                }
                PipelinePayload::Control(ControlPayload::Diagnostic(diag)) => {
                    write_record_rows(pipeline, &mut rows, env);
                    crate::render_stage_diag(env, &diag);
                    if let Some(failure) = crate::classify_diag(&diag, env) {
                        failures.push(failure);
                    }
                }
            }
            continue;
        }
        match payload {
            PipelinePayload::Data(v) => crate::eval::write_val_stdout(&v),
            PipelinePayload::Bytes(b) => {
                use std::io::Write;
                fshell_tty::mark_cursor_state_unknown_for_stdout_output(&b);
                let _ = std::io::stdout().write_all(&b);
            }
            PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Bytes(bytes))) => {
                // Command stderr stream content is output, not failure.
                crate::write_stderr_bytes(&bytes);
            }
            PipelinePayload::Control(ControlPayload::Stderr(StderrPayload::Text(text))) => {
                crate::write_stderr_stream(&text);
            }
            PipelinePayload::Control(ControlPayload::Diagnostic(diag)) => {
                crate::render_stage_diag(env, &diag);
                if let Some(failure) = crate::classify_diag(&diag, env) {
                    failures.push(failure);
                }
            }
        }
    }
    write_record_rows(pipeline, &mut rows, env);
    finish_pipeline_statement(env, &outcomes, failures)
}

/// Write the records buffered for a person as the one table they form.
fn write_record_rows(pipeline: &Pipeline, rows: &mut Vec<Val>, env: &Env) {
    if rows.is_empty() {
        return;
    }
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = crate::presentation::write_records(&mut out, pipeline, rows, env);
    let _ = out.flush();
    rows.clear();
}

/// Commit a statement pipeline's outcome: its status, how it failed, and any
/// request a stage made to end the shell.
fn finish_pipeline_statement(
    env: &Env,
    outcomes: &crate::execution::PipelineOutcomes,
    failures: Vec<crate::PipelineFailure>,
) -> Result<Flow, Diagnostic> {
    let pipefail = env.options.read().pipefail;
    let outcome = crate::pipeline_finalize(outcomes, failures, pipefail);
    let flow = crate::apply_pipeline_outcome(env, outcome);

    // A spawned stage (e.g. a user function or `exec`) may have asked the shell
    // to leave; it cannot return `Flow::Exit` itself. The finalized status is
    // available only now, so a stage-status request is resolved here rather
    // than guessed while the stage is still running.
    if let Some(request) = env.job_control.exit_request.lock().take() {
        let code = match request {
            crate::job_control::ExitRequest::Code(code) => code,
            crate::job_control::ExitRequest::StageStatus => env.exit_code() as i32,
        };
        env.set_exit_code(code as i64);
        return Ok(Flow::Exit(code));
    }
    flow
}

/// Run a statement that is one plain call to a native function as the only
/// stage of its pipeline would, without a stage task or channels: the body
/// writes where the statement writes, and the call records its status or
/// failure in the pipeline's single stage slot.
async fn call_function_statement(
    name: &str,
    args: &[Expr],
    span: &fshell_core::span::Span,
    def: &Arc<crate::FnDef>,
    env: &Env,
    outcomes: &Arc<crate::execution::PipelineOutcomes>,
    failures: &mut Vec<crate::PipelineFailure>,
) {
    outcomes.set_stages(1);
    let mut stage_env = env.clone();
    stage_env.attach_stage(outcomes.clone(), crate::execution::Slot::Stage(0));
    stage_env.stage_span = Some(span.clone());
    let call = match expand_command_args(args, &stage_env).await {
        Ok(args) => crate::function::call(name, def, args, &stage_env).await,
        Err(error) => Err(error),
    };
    match call {
        Ok(crate::function::Call {
            end: crate::function::CallEnd::Exit(code),
            ..
        }) => {
            *env.job_control.exit_request.lock() =
                Some(crate::job_control::ExitRequest::Code(code));
        }
        Ok(crate::function::Call {
            end: crate::function::CallEnd::Interrupted,
            ..
        }) => {
            *env.job_control.exit_request.lock() = Some(crate::job_control::ExitRequest::Code(130));
        }
        // A bare call's value is not output.
        Ok(crate::function::Call { status, .. }) => stage_env.record_stage_status(status),
        Err(diag) => {
            let diag = crate::eval::with_diagnostic_span(diag, stage_env.stage_span.clone());
            let diag = crate::function::through_call(diag, name, span);
            stage_env.record_stage_failure(diag.clone());
            match &env.output {
                Some(sink) => {
                    let _ = sink.send(PipelinePayload::diagnostic(diag));
                }
                None => {
                    crate::render_stage_diag(env, &diag);
                    if let Some(failure) = crate::classify_diag(&diag, env) {
                        failures.push(failure);
                    }
                }
            }
        }
    }
}

pub(crate) fn run_script_stmt<'a>(
    stmt: &'a Stmt,
    env: &'a Env,
) -> Pin<Box<dyn Future<Output = Result<Flow, Diagnostic>> + Send + 'a>> {
    Box::pin(async move {
        match stmt.unpack() {
            Stmt::And(a, b) => {
                let old_errexit = {
                    let opts = env.options.read();
                    opts.errexit
                };
                if old_errexit {
                    let mut opts = env.options.write();
                    opts.errexit = false;
                }
                let res = run_script_stmt(a, env).await;
                if old_errexit {
                    let mut opts = env.options.write();
                    opts.errexit = true;
                }
                let flow = res?;
                if !flow.is_normal() {
                    return Ok(flow);
                }
                let last_ec = env.exit_code();
                if last_ec == 0 {
                    run_script_stmt(b, env).await
                } else {
                    Ok(Flow::Normal)
                }
            }
            Stmt::Or(a, b) => {
                let old_errexit = {
                    let opts = env.options.read();
                    opts.errexit
                };
                if old_errexit {
                    let mut opts = env.options.write();
                    opts.errexit = false;
                }
                let res = run_script_stmt(a, env).await;
                if old_errexit {
                    let mut opts = env.options.write();
                    opts.errexit = true;
                }
                match res {
                    Ok(Flow::Normal) => {
                        let last_ec = env.exit_code();
                        if last_ec != 0 {
                            run_script_stmt(b, env).await
                        } else {
                            Ok(Flow::Normal)
                        }
                    }
                    Ok(Flow::ConditionFalse) => run_script_stmt(b, env).await,
                    Err(error) => Err(error),
                    Ok(flow) => Ok(flow),
                }
            }
            Stmt::Expr(expr) => {
                if let Expr::Pipeline(pipeline) = expr.unpack() {
                    return run_pipeline_statement(pipeline, env).await;
                } else if matches!(expr.unpack(), Expr::If { .. }) {
                    // A composite statement publishes the status of the statement it
                    // executed last, and evaluating it as a *value* would discard
                    // both that status and its control flow (`return`/`exit`).
                    let (flow, _) = crate::eval::eval_if_stmt(expr, env).await?;
                    return Ok(flow);
                } else {
                    let val = match eval_expr_flow(expr, env).await? {
                        ExprOutcome::Value(v) => v,
                        other => return Ok(other.into_flow()),
                    };
                    crate::eval::remember_result(env, &val);
                    if val != Val::Null && !matches!(val, Val::Bool(_)) {
                        if crate::presentation::to_person(env) {
                            use std::io::Write;
                            let mut out = std::io::stdout().lock();
                            let _ = crate::presentation::write_value(&mut out, &val, env);
                            let _ = out.flush();
                        } else {
                            println!("{}", val.to_text());
                        }
                    }
                    let exit_code = match &val {
                        Val::Bool(false) => 1,
                        _ => 0,
                    };
                    env.set_exit_code(exit_code);
                    let errexit_enabled = env.options.read().errexit;
                    if errexit_enabled && exit_code != 0 {
                        return Ok(Flow::Exit(exit_code as i32));
                    }
                }
                Ok(Flow::Normal)
            }
            _ => {
                match eval_stmt(stmt, env, false).await {
                    Ok(Flow::Normal) => {
                        // A statement that published a status of its own — a
                        // composite's body, a command — keeps it; one that has no
                        // status completes successfully.
                        if let exit @ Flow::Exit(_) = crate::eval::complete_statement(stmt, env) {
                            return Ok(exit);
                        }
                    }
                    Ok(Flow::ConditionFalse) => {
                        env.set_exit_code(1);
                        return Ok(Flow::ConditionFalse);
                    }
                    Ok(flow) => return Ok(flow),
                    Err(e) => {
                        env.set_exit_code(1);
                        return Err(e);
                    }
                }
                Ok(Flow::Normal)
            }
        }
    })
}

pub(crate) fn val_type_precedence(val: &Val) -> u8 {
    match val {
        Val::Null => 0,
        Val::Bool(_) => 1,
        Val::Int(_) => 2,
        Val::Float(_) => 3,
        Val::String(_) => 4,
        Val::DateTime(_) => 5,
        Val::Blob(_) => 6,
        Val::List(_) => 7,
        Val::Map(_) => 8,
        Val::ObjectGraph { .. } => 9,
        Val::Capability(_) => 10,
        Val::ReactiveStream(_) => 11,
    }
}

#[cfg(test)]
mod expression_diagnostics {
    use super::*;
    use crate::execution::{PipelineOutcomes, Slot};

    fn context() -> (Env, Arc<PipelineOutcomes>) {
        let mut env = Env::for_command();
        env.options.write().errexit = false;
        let outcomes = PipelineOutcomes::new();
        outcomes.set_stages(1);
        env.attach_stage(outcomes.clone(), Slot::Stage(0));
        (env, outcomes)
    }

    fn error() -> EngineError {
        let source = std::sync::Arc::new(fshell_core::span::SourceFile::eval("missing_field"));
        EngineError::VariableNotFound {
            name: "missing_field".into(),
            span: Some(fshell_core::span::Span::new(
                source,
                fshell_core::span::SpanRange::new(0, 13),
            )),
        }
    }

    fn assert_error(error: &fshell_core::diagnostic::Diagnostic) {
        assert_eq!(
            error.code(),
            fshell_core::diagnostic::ErrorCode::VariableNotFound,
            "{error:?}"
        );
        assert_eq!(
            error.labels().first().map(|label| label.range),
            Some(fshell_core::span::SpanRange::new(0, 13))
        );
        assert!(error.message().contains("missing_field"), "{error:?}");
    }

    #[tokio::test]
    async fn stream_and_finalizer_keep_the_same_error_type_and_span() {
        let (env, outcomes) = context();
        let (tx, mut rx) = crate::pipe_channel(1);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            report_stage_diagnostic(&env, &tx, error().diagnostic()),
        )
        .await
        .expect("diagnostic send deadline");
        let PipelinePayload::Control(ControlPayload::Diagnostic(diag)) =
            rx.recv().await.expect("diagnostic")
        else {
            unreachable!("expected diagnostic")
        };
        assert_error(&diag);
        drop(tx);
        assert!(rx.recv().await.is_none());
        let result = crate::apply_pipeline_outcome(
            &env,
            crate::pipeline_finalize(&outcomes, Vec::new(), false),
        );
        assert_error(&result.expect_err("expression failure must unwind"));
        assert_eq!(env.exit_code(), 1);
    }

    #[tokio::test]
    async fn closed_output_does_not_erase_the_recorded_typed_failure() {
        let (env, outcomes) = context();
        let (tx, rx) = crate::pipe_channel(1);
        drop(rx);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            report_stage_diagnostic(&env, &tx, error().diagnostic()),
        )
        .await
        .expect("closed send deadline");
        let result = crate::apply_pipeline_outcome(
            &env,
            crate::pipeline_finalize(&outcomes, Vec::new(), false),
        );
        assert_error(&result.expect_err("recorded failure must survive output closure"));
        assert_eq!(env.exit_code(), 1);
    }
}

/// The "command not found" message: which words are reported missing, and the
/// correction a missing one is offered.
#[cfg(test)]
mod not_found {
    use super::*;

    #[test]
    fn a_builtin_registered_as_a_future_is_not_a_missing_command() {
        let env = Env::new();
        env.register_async_builtin("explain", |_, _, _, _, _| async { Ok(()) });
        assert!(resolves_to_command(&env, "explain"));
        assert!(!resolves_to_command(&env, "explian"));
    }

    #[test]
    fn a_word_the_shell_cannot_run_is_never_its_own_correction() {
        let env = Env::new();
        env.register_builtin("cd", Arc::new(|_, _, _, _, _| Ok(())));
        env.options.write().disabled_builtins.push("cd".to_string());
        assert_eq!(
            crate::suggestions::get_suggested_command("cd", &env, None),
            None
        );
    }

    #[test]
    fn a_local_directory_does_not_make_its_name_a_command() {
        let env = Env::new();
        let directory = tempfile::tempdir().expect("a temporary working directory");
        std::fs::create_dir(directory.path().join("build")).expect("a `build` directory");
        env.set_cwd(directory.path().to_path_buf());
        assert!(!resolves_to_command(&env, "build"));
        assert!(resolves_to_command(&env, "./build"));
    }
}
