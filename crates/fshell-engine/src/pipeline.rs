// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::Flow;
use crate::eval::{
    decode_csv_records, decode_yaml_documents, json_value_to_val, run_document_boundary,
    stmt_label, val_to_json_value,
};
use crate::{
    CapAction, EngineError, Env, ExprOutcome, LocalScope, PendingSuggestion, PipeSender,
    PipeStream, PipelinePayload, SuggestionMode, cmp_vals, eval_expr, eval_expr_flow, eval_stmt,
    expand_alias_with_args, get_suggested_command, is_external_command_at, pipeline_channel_size,
    render_bar_chart, render_table, run_boundary_operator,
};
use fshell_core::lock::{Mutex, RwLock};
use fshell_core::{
    Expr, FshDiag, Parser, Pipeline, PipelineStage, SerializationFormat, Stmt, StringPart,
    TypeConstraint, Val,
};
use fshell_hash::{FxHashMap, FxHashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;
use ustr::ustr;

fn function_exists(env: &Env, name: &str) -> bool {
    env.fns.read().contains_key(name) || env.posix_fns.read().contains_key(name)
}

/// Build the per-record local scope for `filter`/`map`, chained onto the
/// enclosing local scope so function parameters and outer bindings stay visible
/// while the record fields shadow them.
fn record_scope(
    fields: FxHashMap<String, Val>,
    parent: Option<&Arc<LocalScope>>,
) -> Arc<LocalScope> {
    let frame = Arc::new(RwLock::new(fields));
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
) -> Result<Vec<CapturedOutput>, EngineError> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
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
            let _ = tx_err.send(PipelinePayload::Structured(e.into())).await;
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
            PipelinePayload::Structured(d) => {
                // Command stderr stream content is output, not failure: pass
                // it to the shell's stderr and keep collecting.
                if let Some(bytes) = d.stderr_bytes() {
                    crate::write_stderr_bytes(bytes);
                    continue;
                }
                if let Some(text) = d.stderr_text() {
                    crate::write_stderr_stream(&text);
                    continue;
                }
                crate::render_stage_diag(env, &d);
                // An engine-level error still unwinds the expansion, so a failure
                // inside a substitution is not quietly swallowed.
                if let crate::PipelineFailure::Hard(diag) = crate::classify_diag(d) {
                    return Err(match diag {
                        Some(diag) => crate::engine_error_from_diag(&diag),
                        None => EngineError::PipelineError {
                            message: "a pipeline stage failed".to_string(),
                            span: None,
                        },
                    });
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
    Ok(results)
}

pub async fn collect_pipeline(pipeline: &Pipeline, env: &Env) -> Result<Vec<Val>, EngineError> {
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
pub async fn collect_pipeline_bytes(
    pipeline: &Pipeline,
    env: &Env,
) -> Result<Vec<u8>, EngineError> {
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
    let (tx, rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
    let env_clone = env.clone();
    let pipeline_clone = pipeline.clone();
    let tx_err = tx.clone();
    tokio::spawn(async move {
        if let Err(e) = execute_pipeline(&pipeline_clone, &env_clone, tx).await {
            let _ = tx_err.send(PipelinePayload::Structured(e.into())).await;
        }
    });
    rx
}

/// Check that a Val satisfies the given type constraint.
/// Returns Ok(()) if it does, Err with a message if not.
pub(crate) fn check_type_constraint(val: &Val, constraint: &TypeConstraint) -> Result<(), String> {
    use ustr::ustr;
    match (val, constraint) {
        (_, TypeConstraint::Any) => Ok(()),
        (Val::Null, _) => Ok(()), // null satisfies any constraint
        (val, TypeConstraint::Primitive(name)) => {
            if name.to_lowercase() == val.type_name().to_lowercase() {
                Ok(())
            } else {
                Err(format!(
                    "type constraint error: expected primitive '{}', got '{}'",
                    name,
                    val.type_name()
                ))
            }
        }
        (Val::Map(m), TypeConstraint::Structural { fields, rest, .. }) => {
            for (key, expected_type) in fields {
                match m.get(&ustr(key)) {
                    Some(v) => check_type_constraint(v, expected_type)?,
                    None => {
                        return Err(format!("type constraint error: missing field '{}'", key));
                    }
                }
            }
            // Check for unexpected fields if `rest` is false
            if !*rest {
                for key in m.keys() {
                    if !fields.iter().any(|(k, _)| k == key.as_str()) {
                        return Err(format!("type constraint error: unexpected field '{}'", key));
                    }
                }
            }
            Ok(())
        }
        _ => Err(format!(
            "type constraint error: expected structural constraint, got '{}'",
            val.type_name()
        )),
    }
}

/// Extract referenced identifier names from an expression tree.
/// Used to minimize local variable clones in filter/map pipeline stages.
fn referenced_idents(expr: &Expr) -> FxHashSet<String> {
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
        Expr::Not(inner) => collect_expr_idents(inner, idents),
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
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
    execute_pipeline_owned_with_input(pipeline, env, tx, None)
}

fn execute_pipeline_owned_with_input(
    pipeline: Pipeline,
    env: Env,
    tx: PipeSender,
    input: Option<PipeStream>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
    Box::pin(async move { execute_pipeline_with_input(&pipeline, &env, tx, input).await })
}

fn execute_pipeline_owned_with_input_and_cancellation(
    pipeline: Pipeline,
    env: Env,
    tx: PipeSender,
    input: Option<PipeStream>,
    cancel_tx: tokio::sync::watch::Sender<bool>,
    cancel_rx: tokio::sync::watch::Receiver<bool>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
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
    Engine(String),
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
                "redirect path evaluation error: {e}"
            )));
        }
    };
    let path_buf = env.resolve_path(&path_val);
    // A denied capability is not a redirection that failed: it is the shell
    // refusing to perform the operation, and it must abort.
    env.enforce_capability("write_redirect", CapAction::WriteFile(path_buf.clone()))
        .map_err(|e| PlanError::Engine(e.to_string()))?;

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
    let file = options.open(&path_buf).await.map_err(|e| {
        if noclobber && !append && !is_dev_null && path_buf.exists() {
            PlanError::Redirection(format!("noclobber: file '{}' already exists", path_val))
        } else {
            PlanError::Redirection(format!(
                "failed to open redirect target '{}': {e}",
                path_val
            ))
        }
    })?;
    Ok(Arc::new(tokio::sync::Mutex::new(file)))
}

async fn build_pipeline_plan(pipeline: &Pipeline, env: &Env) -> Result<Vec<PlannedStage>, String> {
    // The router sends this form to the POSIX engine, so reaching it here means
    // native was chosen explicitly. Native cannot persist a redirection on the
    // shell, and silently doing nothing to the shell is worse than saying so.
    if crate::compat::exec_shell_redirection(pipeline) {
        return Err(
            "`exec` with redirections changes the shell itself, which is POSIX semantics"
                .to_string(),
        );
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
        return Err("invalid pipeline boundary metadata".to_string());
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

        if operations.is_empty() {
            if inputs.is_empty() && outputs.is_empty() {
                continue;
            }
            return Err("pipeline redirection has no command stage".to_string());
        }
        if operations.len() != 1 {
            return Err("pipeline segment contains more than one command stage".to_string());
        }

        let is_last_segment = segment_index + 1 == ranges.len();
        for input in inputs {
            planned.push(PlannedStage::Ast {
                stage: input,
                is_last: false,
                stdio: None,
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
                    Err(PlanError::Engine(message)) => return Err(message),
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
            Some(message) => planned.push(PlannedStage::Failure { message }),
            None => planned.push(PlannedStage::Ast {
                stage: operations.into_iter().next().expect("checked above"),
                is_last,
                stdio: has_output_route.then(|| stdio_plan(&routes)),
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

fn count_direct_external_stages(stages: &[PlannedStage], env: &Env) -> usize {
    // Mirror the stage dispatch order (variable -> alias -> user function ->
    // async builtin -> builtin -> external fallback) so `expected_spawns` is
    // the number of stages that will reach the external fallback and register a
    // spawn attempt. Counting a stage that is actually handled earlier (for
    // example an async builtin that also exists on PATH) makes the barrier
    // unsatisfiable; the executor's `close` releases such a barrier, but the
    // count should still be exact.
    if env.get_async_fallback_handler().is_none() && env.get_fallback_handler().is_none() {
        return 0;
    }
    stages
        .iter()
        .filter(|planned| {
            let PlannedStage::Ast {
                stage: PipelineStage::CommandCall { name, .. },
                ..
            } = planned
            else {
                return false;
            };
            env.get_builtin(name).is_none()
                && env.get_async_builtin(name).is_none()
                && !function_exists(env, name)
                && env.get_alias(name).is_none()
        })
        .count()
}

async fn write_redirect_file(
    file: &Arc<tokio::sync::Mutex<tokio::fs::File>>,
    payload: &PipelinePayload,
) -> Result<(), String> {
    let mut file = file.lock().await;
    match payload {
        PipelinePayload::Data(value) => {
            if let Val::Blob(bytes) = &**value {
                file.write_all(bytes)
                    .await
                    .map_err(|e| format!("redirect write error: {e}"))?;
                return Ok(());
            }
            let text = crate::eval::external_text(value);
            file.write_all(text.as_bytes())
                .await
                .map_err(|e| format!("redirect write error: {e}"))?;
            if !text.ends_with('\n') {
                file.write_all(b"\n")
                    .await
                    .map_err(|e| format!("redirect write error: {e}"))?;
            }
        }
        PipelinePayload::Bytes(bytes) => file
            .write_all(bytes)
            .await
            .map_err(|e| format!("redirect write error: {e}"))?,
        PipelinePayload::Structured(diagnostic) => {
            if let Some(bytes) = diagnostic.stderr_bytes() {
                file.write_all(bytes)
                    .await
                    .map_err(|e| format!("redirect write error: {e}"))?;
            } else {
                file.write_all(diagnostic.to_string().as_bytes())
                    .await
                    .map_err(|e| format!("redirect write error: {e}"))?;
                file.write_all(b"\n")
                    .await
                    .map_err(|e| format!("redirect write error: {e}"))?;
            }
        }
    }
    Ok(())
}

async fn route_payload(
    payload: PipelinePayload,
    route: &OutputRoute,
    out_tx: &PipeSender,
) -> Result<(), String> {
    match route {
        OutputRoute::Data => {
            let payload = match payload {
                PipelinePayload::Structured(diagnostic) => match diagnostic.stderr_bytes() {
                    Some(bytes) => PipelinePayload::Bytes(bytes::Bytes::copy_from_slice(bytes)),
                    None => PipelinePayload::Data(Arc::new(Val::String(diagnostic.to_string()))),
                },
                other => other,
            };
            out_tx
                .send(payload)
                .await
                .map_err(|_| "pipeline output channel closed".to_string())?;
        }
        OutputRoute::Diagnostic => {
            // Payloads routed to fd 2 are stream content, never diagnostics:
            // tag them so the statement boundary routes the bytes without
            // recording a failure.
            let payload = match payload {
                PipelinePayload::Data(value) => {
                    PipelinePayload::Structured(fshell_core::diagnostic::FshDiag::new(
                        fshell_core::diagnostic::StderrStream(value.to_text()),
                    ))
                }
                // Raw bytes stay raw: a record would gain a newline.
                PipelinePayload::Bytes(bytes) => {
                    PipelinePayload::Structured(fshell_core::diagnostic::FshDiag::new(
                        fshell_core::diagnostic::StderrBytes(bytes.to_vec()),
                    ))
                }
                other => other,
            };
            out_tx
                .send(payload)
                .await
                .map_err(|_| "pipeline output channel closed".to_string())?;
        }
        OutputRoute::File(file) => write_redirect_file(file, &payload).await?,
        OutputRoute::Closed => {}
    }
    Ok(())
}

/// One turn of [`execute_output_route`]: a payload from one of its streams, or the
/// end of one of them.
enum RouteInput {
    Payload(PipelinePayload),
    DataClosed,
    DiagnosticsClosed,
}

/// Take the next payload from whichever of the route's streams has one.
///
/// `data` is the last stage's output and `diagnostics` is everything earlier
/// stages forked off before a downstream stage could swallow it. Their relative
/// order is not meaningful — they are different destinations' worth of output —
/// so this is a plain select, and `Receiver::recv` is cancellation-safe.
async fn next_route_input(
    data: Option<&mut PipeStream>,
    diagnostics: Option<&mut PipeStream>,
) -> Option<RouteInput> {
    match (data, diagnostics) {
        (None, None) => None,
        (Some(rx), None) => Some(match rx.recv().await {
            Some(payload) => RouteInput::Payload(payload),
            None => RouteInput::DataClosed,
        }),
        (None, Some(rx)) => Some(match rx.recv().await {
            Some(payload) => RouteInput::Payload(payload),
            None => RouteInput::DiagnosticsClosed,
        }),
        (Some(data_rx), Some(diagnostics_rx)) => Some(tokio::select! {
            payload = data_rx.recv() => match payload {
                Some(payload) => RouteInput::Payload(payload),
                None => RouteInput::DataClosed,
            },
            payload = diagnostics_rx.recv() => match payload {
                Some(payload) => RouteInput::Payload(payload),
                None => RouteInput::DiagnosticsClosed,
            },
        }),
    }
}

async fn execute_output_route(
    routes: OutputRoutes,
    mut data: Option<PipeStream>,
    mut diagnostics: Option<PipeStream>,
    out_tx: PipeSender,
    env: Env,
) {
    // Two streams meet at the boundary: the last stage's data, routed by payload
    // kind, and the pipeline's diagnostics. Routing both here is what makes a
    // redirect move text without erasing the failure it reports.
    loop {
        let Some(next) = next_route_input(data.as_mut(), diagnostics.as_mut()).await else {
            break;
        };
        let payload = match next {
            RouteInput::Payload(payload) => payload,
            RouteInput::DataClosed => {
                // Everything upstream has finished: its fork tasks dropped
                // their diagnostic senders before closing the data stream.
                // Drain what they queued and stop. Waiting for the shared
                // channel to close would deadlock against every downstream
                // non-last stage, whose fork holds another sender while it
                // waits for this route's output.
                if let Some(diagnostics_rx) = diagnostics.as_mut() {
                    while let Ok(payload) = diagnostics_rx.try_recv() {
                        if let Err(error) = route_payload(payload, &routes.stderr, &out_tx).await {
                            let diag = FshDiag::from(fshell_core::ShellError::new(
                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                error,
                            ));
                            env.record_stage_failure(diag.clone());
                            let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
                            break;
                        }
                    }
                }
                break;
            }
            RouteInput::DiagnosticsClosed => {
                diagnostics = None;
                continue;
            }
        };
        // Cancellation discards stale data, but a diagnostic must still reach
        // its redirected destination after the failure stops the data workers.
        if !matches!(&payload, PipelinePayload::Structured(_)) && env.pipeline_cancelled() {
            continue;
        }
        let route = match &payload {
            PipelinePayload::Structured(_) => &routes.stderr,
            _ => &routes.stdout,
        };
        if let Err(error) = route_payload(payload, route, &out_tx).await {
            // A destination that cannot be written is a command-level failure:
            // the pipeline reports it and carries on with status 1.
            let diag = FshDiag::from(fshell_core::ShellError::new(
                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                error,
            ));
            env.record_stage_failure(diag.clone());
            let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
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

async fn join_stage_tasks(stage_tasks: Vec<tokio::task::JoinHandle<()>>) -> Result<(), String> {
    for task in stage_tasks {
        task.await
            .map_err(|error| format!("pipeline stage task failed: {error}"))?;
    }
    Ok(())
}

async fn join_pipeline_stages(
    stage_tasks: Vec<tokio::task::JoinHandle<()>>,
    env: &Env,
    pipeline_job: Option<&Arc<crate::job_control::PipelineJobContext>>,
) -> Result<(), String> {
    // Dispatch is over: release stages still waiting on the launch barrier
    // before awaiting them, so the join can always make progress.
    if let Some(job) = pipeline_job {
        job.close();
    }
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
) -> Result<(), String> {
    execute_pipeline_with_input(pipeline, env, tx, None).await
}

async fn execute_pipeline_with_input(
    pipeline: &Pipeline,
    env: &Env,
    tx: PipeSender,
    initial_input: Option<PipeStream>,
) -> Result<(), String> {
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
) -> Result<(), String> {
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
) -> Result<(), String> {
    if pipeline.stages.is_empty() {
        return Ok(());
    }
    let stages = build_pipeline_plan(pipeline, env).await?;
    let expected_external_stages = count_direct_external_stages(&stages, env);
    // A multi-stage foreground pipeline is one terminal job. Every external
    // process launched by its stages shares this context, and its final owner
    // returns the terminal after all stage tasks have joined.
    let pipeline_job = if env.pipeline_job.is_none()
        && expected_external_stages > 0
        && stages.len() > 1
        && !crate::is_test_mode()
    {
        let owns_terminal = !env.is_captured
            && unsafe {
                libc::isatty(libc::STDIN_FILENO) == 1 && libc::isatty(libc::STDOUT_FILENO) == 1
            };
        Some(Arc::new(crate::job_control::PipelineJobContext::new(
            unsafe { libc::getpgrp() },
            owns_terminal,
            expected_external_stages,
        )))
    } else {
        None
    };
    let stage_pipeline_job = pipeline_job.clone().or_else(|| env.pipeline_job.clone());
    // Release any stage blocked in `wait_for_launch` when this pipeline stops
    // dispatching, including on an early error return that never reaches the
    // join below.
    let _launch_barrier = crate::job_control::PipelineJobBarrierGuard::new(pipeline_job.clone());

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
                    PlannedStage::Ast { .. } | PlannedStage::Failure { .. }
                )
            })
            .count(),
    );

    // Diagnostics travel on their own channel rather than in the data stream: a
    // failure marker must reach the pipeline's diagnostic destination even when a
    // later stage never reads its input. Every hop forks one off below; the
    // output-route stage (or the caller's stream, when no route is planned) is
    // where they come back together.
    let (diag_tx, diag_rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
    let mut diag_rx = Some(diag_rx);

    let input_preferences: Vec<_> = stages
        .iter()
        .map(|stage| match stage {
            PlannedStage::Ast {
                stage: PipelineStage::CommandCall { name, .. },
                ..
            } => env.command_input_preference(name),
            // A redirection moves bytes to a file or descriptor; framing a
            // command's text into records first would add newlines.
            PlannedStage::OutputRoute { .. } => crate::InputPreference::Bytes,
            _ => crate::InputPreference::Records,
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
        let (stage_tx, mut stage_rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
        let mut env_clone = env.clone();
        env_clone.pipeline_job = stage_pipeline_job.clone();
        // Every command records into its own slot. A redirection route belongs
        // to the command it follows; only the route after the last command is
        // the pipeline's own output boundary.
        let stage_slot = match &planned_stage {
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
        let (stage_clone, is_last) = match planned_stage {
            PlannedStage::Ast {
                stage,
                is_last,
                stdio,
            } => {
                env_clone.stdio_plan = stdio;
                (Some(stage), is_last)
            }
            PlannedStage::Failure { message } => {
                // The command never starts. Its diagnostic still travels through
                // the following route stage, so redirection decides where it is
                // shown without deciding whether the command failed.
                let diag = FshDiag::from(fshell_core::ShellError::new(
                    fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                    message,
                ));
                let env_for_failure = env_clone.clone();
                spawn_stage!(async move {
                    env_for_failure.record_stage_failure(diag.clone());
                    let _ = stage_tx.send(PipelinePayload::Structured(diag)).await;
                });
                current_rx = Some(stage_rx);
                continue;
            }
            PlannedStage::OutputRoute { routes, is_last } => {
                let out_tx = if is_last { tx.clone() } else { stage_tx };
                let current_rx_for_route = current_rx.take();
                let diagnostics_for_route = diag_rx.take();
                let env_for_route = env_clone.clone();
                spawn_stage!(async move {
                    execute_output_route(
                        routes,
                        current_rx_for_route,
                        diagnostics_for_route,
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
        env_clone.is_last_stage = is_last;
        let out_tx = if is_last { tx.clone() } else { stage_tx };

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
                        let is_user_fn = function_exists(&env_clone, &name);
                        let is_builtin = env.get_builtin(&name).is_some();
                        let env_path = Some(env_clone.vars.read()).and_then(|vars| {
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
                        });
                        let is_external =
                            is_external_command_at(&name, env_path.as_deref(), &env_clone.cwd());
                        !(is_user_fn || is_builtin || is_external)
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
                        found.ok_or_else(|| format!("Undefined variable: {}", var_name))?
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
                    if !env_clone.prompt.alias_suppressed.load(Ordering::Relaxed)
                        && let Some(expansion) = env_clone.get_alias(&name)
                        && env_clone.get_builtin(&name).is_none()
                        && !function_exists(&env_clone, &name)
                    {
                        let env_for_alias = env_clone.clone();
                        let out_tx_alias = out_tx.clone();
                        let in_rx_alias = current_rx;
                        let cancel_alias = cancel_rx.clone();
                        let cancel_tx_alias = cancel_tx.clone();

                        // Evaluate extra args so variables are resolved before
                        // we serialize them back into source form.
                        let mut extra_args = Vec::new();
                        for arg in args {
                            extra_args.push(eval_expr(&arg, &env_clone).await?);
                        }

                        spawn_stage!(async move {
                            if *cancel_alias.borrow() {
                                return;
                            }
                            // Suppress alias expansion during recursive eval to prevent infinite recursion.
                            env_for_alias
                                .prompt
                                .alias_suppressed
                                .store(true, Ordering::Relaxed);
                            let full_src = expand_alias_with_args(&expansion, &extra_args);
                            // Forward piped input by executing the expansion in
                            // the same pipeline executor used by the outer
                            // command. The first pipeline statement consumes
                            // the receiver; later statements in a multi-
                            // statement alias have no implicit stdin.
                            let mut alias_input = in_rx_alias;
                            let mut parser = fshell_core::Parser::new(&full_src);
                            let stmts = match parser.parse_statements() {
                                Ok(s) => s,
                                Err(e) => {
                                    let _ = out_tx_alias
                                        .send(PipelinePayload::Structured(
                                            format!("alias '{}' expansion error: {}", name, e)
                                                .into(),
                                        ))
                                        .await;
                                    return;
                                }
                            };
                            for stmt in stmts {
                                if let Stmt::Expr(expr) = stmt.unpack() {
                                    match expr.unpack() {
                                        Expr::Pipeline(pipeline)
                                        | Expr::InlinePipeline(pipeline) => {
                                            let pipeline_clone = pipeline.clone();
                                            let env_exec = env_for_alias.clone();
                                            let out_tx_exec = out_tx_alias.clone();
                                            let handle = tokio::spawn(
                                                execute_pipeline_owned_with_input_and_cancellation(
                                                    pipeline_clone,
                                                    env_exec,
                                                    out_tx_exec,
                                                    alias_input.take(),
                                                    cancel_tx_alias.clone(),
                                                    cancel_alias.clone(),
                                                ),
                                            );
                                            match handle.await {
                                                Ok(Ok(())) => {}
                                                Ok(Err(error)) => {
                                                    let _ = out_tx_alias
                                                        .send(PipelinePayload::Structured(
                                                            format!(
                                                                "alias '{}' pipeline task failed: {}",
                                                                name, error
                                                            )
                                                            .into(),
                                                        ))
                                                        .await;
                                                    return;
                                                }
                                                Err(join_error) => {
                                                    let _ = out_tx_alias
                                                        .send(PipelinePayload::Structured(
                                                            format!(
                                                                "alias '{}' pipeline task failed: {}",
                                                                name, join_error
                                                            )
                                                            .into(),
                                                        ))
                                                        .await;
                                                    return;
                                                }
                                            }
                                        }
                                        _ => match eval_expr(expr, &env_for_alias).await {
                                            Ok(Val::List(items)) => {
                                                for item in items {
                                                    if out_tx_alias
                                                        .send(PipelinePayload::Data(Arc::new(item)))
                                                        .await
                                                        .is_err()
                                                    {
                                                        break;
                                                    }
                                                }
                                            }
                                            Ok(other) if other != Val::Null => {
                                                let _ = out_tx_alias
                                                    .send(PipelinePayload::Data(Arc::new(other)))
                                                    .await;
                                            }
                                            Err(e) => {
                                                let _ = out_tx_alias
                                                    .send(PipelinePayload::Structured(
                                                        e.to_string().into(),
                                                    ))
                                                    .await;
                                                return;
                                            }
                                            _ => {}
                                        },
                                    }
                                } else {
                                    if let Err(e) = eval_stmt(&stmt, &env_for_alias, false).await {
                                        let _ = out_tx_alias
                                            .send(PipelinePayload::Structured(e.to_string().into()))
                                            .await;
                                        return;
                                    }
                                }
                            }
                            env_for_alias
                                .prompt
                                .alias_suppressed
                                .store(false, Ordering::Relaxed);
                            drop(cancel_tx_alias);
                        });
                    } else {
                        // Alias shadows builtin/function — surface a diagnostic unless silenced.
                        if !env_clone.options.read().quiet_aliases
                            && env_clone.get_alias(&name).is_some()
                            && (env_clone.get_builtin(&name).is_some()
                                || function_exists(&env_clone, &name))
                        {
                            let _ = out_tx
                                .send(PipelinePayload::Structured(
                                    format!(
                                        "warning: alias '{}' shadows builtin/function — expansion skipped (setopt quiet_aliases to silence)",
                                        name
                                    )
                                    .into(),
                                ))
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
                                    fshell_hash::FxBuildHasher::default(),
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

                        let mut evaluated_args = Vec::new();
                        // Source quoting per argument, kept beside the values
                        // rather than inside them: quoting describes the word,
                        // not the value, so it has no place on `Val`. `None`
                        // marks an argument with no source word of its own.
                        let mut word_origins: Vec<Option<crate::word::ExpandedWord>> =
                            Vec::with_capacity(args.len());
                        for arg in args {
                            if let Expr::String(parts) = arg.unpack() {
                                let word = crate::eval::eval_word(parts, &env_clone).await?;
                                evaluated_args.push(Val::String(word.text()));
                                word_origins.push(Some(word));
                            } else {
                                evaluated_args.push(eval_expr(&arg, &env_clone).await?);
                                word_origins.push(None);
                            }
                        }

                        fn has_glob_or_braces(args: &[Val]) -> bool {
                            for arg in args {
                                if let Val::String(s) = arg
                                    && (s.contains('*')
                                        || s.contains('?')
                                        || s.contains('{')
                                        || s.contains('}')
                                        || s.contains(".."))
                                {
                                    return true;
                                }
                            }
                            false
                        }

                        let evaluated_args = if evaluated_args.is_empty() {
                            evaluated_args
                        } else if has_glob_or_braces(&evaluated_args) {
                            let env_for_glob = env_clone.clone();
                            let words_for_glob = word_origins.clone();
                            tokio::task::spawn_blocking(move || {
                                crate::glob::expand_args_with_words(
                                    evaluated_args,
                                    &words_for_glob,
                                    &env_for_glob,
                                )
                            })
                            .await
                            .map_err(|e| format!("Glob expansion task failed: {}", e))??
                        } else {
                            crate::glob::expand_args_with_words(
                                evaluated_args,
                                &word_origins,
                                &env_clone,
                            )?
                        };
                        // A builtin shadowing a standard utility hands the
                        // utility every invocation it does not implement.
                        let builtin_declines = env_clone.builtin_declines(&name, &evaluated_args);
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

                        let mut name = name;
                        let is_interactive = !crate::is_test_mode()
                            && unsafe {
                                current_rx.is_none()
                                    && is_last
                                    && libc::isatty(0) == 1
                                    && crate::is_stdout_a_tty()
                            };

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
                            let is_valid = {
                                let is_user_fn = function_exists(&env_clone, &name);
                                let is_builtin = env_clone.get_builtin(&name).is_some();
                                let is_external = is_external_command_at(
                                    &name,
                                    env_path.as_deref(),
                                    &env_clone.cwd(),
                                );
                                let is_path =
                                    name.contains('/') || env_clone.resolve_path(&name).exists();
                                is_user_fn || is_builtin || is_external || is_path
                            };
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
                                let suggestion_mode = env_clone.options.read().suggestion_mode;
                                match suggestion_mode {
                                    SuggestionMode::Blocking => {
                                        eprintln!(
                                            "\x1b[1;33mCommand not found: {}. Did you mean '{}'? [y/N]\x1b[0m",
                                            name, corr
                                        );
                                        eprint!("> ");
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
                                                env_clone.report_stage_error_code(127);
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
                                        }
                                    }
                                    SuggestionMode::Deferred => {
                                        let arg_strs: Vec<String> =
                                            evaluated_args.iter().map(|v| v.to_text()).collect();
                                        let full_suggestion = if arg_strs.is_empty() {
                                            corr.clone()
                                        } else {
                                            let quoted: Vec<String> = arg_strs
                                                .iter()
                                                .map(|s| {
                                                    if s.contains(' ')
                                                        || s.contains('\'')
                                                        || s.contains('"')
                                                        || s.is_empty()
                                                    {
                                                        let escaped = s.replace('\'', "'\\''");
                                                        format!("'{}'", escaped)
                                                    } else {
                                                        s.clone()
                                                    }
                                                })
                                                .collect();
                                            format!("{} {}", corr, quoted.join(" "))
                                        };
                                        eprintln!(
                                            "\x1b[1;33mCommand not found: {}. Did you mean '{}'? Enter 'd' to run it, or 'e' to edit it.\x1b[0m",
                                            name, full_suggestion
                                        );
                                        env_clone.report_stage_error_code(127);
                                        *env_clone.prompt.pending_suggestion.write() =
                                            Some(PendingSuggestion {
                                                corrected: corr,
                                                args: arg_strs,
                                            });
                                        env_clone
                                            .prompt
                                            .suggestion_deferred
                                            .store(true, Ordering::Release);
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

                        // POSIX functions have their own explicit registry.
                        // They must not be represented as native AST functions
                        // with a synthetic comment body.
                        let is_posix_fn = env_clone.posix_fns.read().contains_key(&name);
                        if is_posix_fn && let Some(handler) = crate::posix_handler() {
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
                                    cmd_script,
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
                                        env_clone.report_stage_error();
                                        let _ = out_tx
                                            .send(PipelinePayload::Structured(e.to_string().into()))
                                            .await;
                                    }
                                }
                            });
                            return join_pipeline_stages(stage_tasks, env, pipeline_job.as_ref())
                                .await;
                        }

                        // Check native user-defined functions (single-lock
                        // read to avoid TOCTOU between lookup and body capture).
                        let user_fn = env_clone.fns.read().get(&name).cloned();
                        if let Some(def) = user_fn {
                            spawn_stage!(async move {
                                let crate::FnDef {
                                    params,
                                    ret_type,
                                    body,
                                } = &*def;
                                let _fn_guard = crate::profiler::ProfilerState::guard(
                                    &env_clone.profiler,
                                    &format!("fn_call {}", name),
                                    crate::profiler::ProfilerCategory::FnCall,
                                );

                                // Arity is exact: a call with the wrong number of
                                // arguments is an error rather than silently
                                // filling missing parameters with Null.
                                if evaluated_args.len() != params.len() {
                                    env_clone.report_stage_error();
                                    let diag = fshell_core::diagnostic::FshDiag::from(
                                        fshell_core::ShellError::new(
                                            fshell_core::diagnostic::ErrorCode::InvalidArgument,
                                            format!(
                                                "function `{name}` expects {} argument{}, got {}",
                                                params.len(),
                                                if params.len() == 1 { "" } else { "s" },
                                                evaluated_args.len()
                                            ),
                                        ),
                                    );
                                    let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
                                    return;
                                }

                                // Build a properly scoped environment: clone the shared state
                                // but use local_vars for function parameters so we never
                                // clobber global variables with the same names.
                                let mut local_map = FxHashMap::default();
                                for (idx, param) in params.iter().enumerate() {
                                    let arg_val =
                                        evaluated_args.get(idx).cloned().unwrap_or(Val::Null);
                                    if let Err(e) =
                                        check_type_constraint(&arg_val, &param.constraint)
                                    {
                                        env_clone.report_stage_error();
                                        let _ = out_tx
                                            .send(PipelinePayload::Structured(e.into()))
                                            .await;
                                        return;
                                    }
                                    local_map.insert(param.name.clone(), arg_val);
                                }
                                let mut fn_env = env_clone
                                    .push_scope(Arc::new(fshell_core::RwLock::new(local_map)));
                                // Route every command in the body — including
                                // those nested in control flow — to the
                                // function's own output stream. An unbounded
                                // channel feeds a forwarder so a command never
                                // blocks on the bounded stage channel while the
                                // body is still running.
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
                                fn_env.output = Some(body_tx);
                                let mut last_val: Option<Val> = None;
                                'fn_body: for s in body {
                                    match s.unpack() {
                                        Stmt::Expr(expr) => {
                                            // An `if` in statement position also
                                            // publishes its branch's status, which the
                                            // value path does not; `eval_if_stmt`
                                            // returns the branch's flow and value.
                                            if matches!(expr.unpack(), Expr::If { .. }) {
                                                match crate::eval::eval_if_stmt(expr, &fn_env).await
                                                {
                                                    Ok((Flow::Normal, v)) => last_val = Some(v),
                                                    Ok((Flow::Return(ret), _)) => {
                                                        last_val = Some(ret);
                                                        break 'fn_body;
                                                    }
                                                    // A false result is the branch's
                                                    // status, not a function error.
                                                    Ok((Flow::ConditionFalse, _)) => {}
                                                    Ok((Flow::Exit(code), _)) => {
                                                        // `exit` inside a function must end
                                                        // the script, not error: record it
                                                        // for the statement driver.
                                                        *env_clone
                                                            .job_control
                                                            .exit_request
                                                            .lock() = Some(
                                                            crate::job_control::ExitRequest::Code(
                                                                code,
                                                            ),
                                                        );
                                                        return;
                                                    }
                                                    Ok((flow, _)) => {
                                                        report_function_stray(
                                                            &env_clone, &out_tx, flow,
                                                        )
                                                        .await;
                                                        return;
                                                    }
                                                    Err(e) => {
                                                        report_function_error(
                                                            &env_clone, &out_tx, e,
                                                        )
                                                        .await;
                                                        return;
                                                    }
                                                }
                                            } else if let Expr::Pipeline(pipeline)
                                            | Expr::InlinePipeline(pipeline) =
                                                expr.unpack()
                                            {
                                                // Run the pipeline the way the
                                                // top-level driver does: it routes
                                                // output to the function's stream and
                                                // publishes its status, so `$?` after
                                                // a command in a function matches the
                                                // top level.
                                                match crate::pipeline::run_pipeline_statement(
                                                    pipeline, &fn_env,
                                                )
                                                .await
                                                {
                                                    Ok(Flow::Normal) | Ok(Flow::ConditionFalse) => {
                                                    }
                                                    Ok(Flow::Exit(code)) => {
                                                        *env_clone
                                                            .job_control
                                                            .exit_request
                                                            .lock() = Some(
                                                            crate::job_control::ExitRequest::Code(
                                                                code,
                                                            ),
                                                        );
                                                        return;
                                                    }
                                                    Ok(flow) => {
                                                        report_function_stray(
                                                            &env_clone, &out_tx, flow,
                                                        )
                                                        .await;
                                                        return;
                                                    }
                                                    Err(e) => {
                                                        report_function_error(
                                                            &env_clone, &out_tx, e,
                                                        )
                                                        .await;
                                                        return;
                                                    }
                                                }
                                            } else {
                                                match eval_expr_flow(expr, &fn_env).await {
                                                    // A bare value publishes the
                                                    // same 0/1 status it does at the
                                                    // top level (`false` is 1).
                                                    Ok(ExprOutcome::Value(v)) => {
                                                        fn_env.set_exit_code(match &v {
                                                            Val::Bool(false) => 1,
                                                            _ => 0,
                                                        });
                                                        last_val = Some(v);
                                                    }
                                                    Ok(other) => match other.into_flow() {
                                                        Flow::Return(ret) => {
                                                            last_val = Some(ret);
                                                            break 'fn_body;
                                                        }
                                                        Flow::Exit(code) => {
                                                            *env_clone
                                                                .job_control
                                                                .exit_request
                                                                .lock() = Some(
                                                                crate::job_control::ExitRequest::Code(code),
                                                            );
                                                            return;
                                                        }
                                                        flow => {
                                                            report_function_stray(
                                                                &env_clone, &out_tx, flow,
                                                            )
                                                            .await;
                                                            return;
                                                        }
                                                    },
                                                    Err(e) => {
                                                        report_function_error(
                                                            &env_clone, &out_tx, e,
                                                        )
                                                        .await;
                                                        return;
                                                    }
                                                }
                                            }
                                        }
                                        _ => match eval_stmt(s, &fn_env, false).await {
                                            Ok(Flow::Normal) => {}
                                            Ok(Flow::Return(ret)) => {
                                                last_val = Some(ret);
                                                break 'fn_body;
                                            }
                                            // A false result is the command's
                                            // status, not a function error.
                                            Ok(Flow::ConditionFalse) => {}
                                            Ok(Flow::Exit(code)) => {
                                                // `exit` inside a function ends the script.
                                                *env_clone.job_control.exit_request.lock() = Some(
                                                    crate::job_control::ExitRequest::Code(code),
                                                );
                                                return;
                                            }
                                            Ok(flow) => {
                                                // Stray `break`/`continue`/`exit`/`return`
                                                // inside a function body called from a
                                                // pipeline stage: report as hard error.
                                                report_function_stray(&env_clone, &out_tx, flow)
                                                    .await;
                                                return;
                                            }
                                            Err(e) => {
                                                report_function_error(&env_clone, &out_tx, e).await;
                                                return;
                                            }
                                        },
                                    }
                                }
                                // Enforce the declared `-> T` return type.
                                if let Some(expected) = &ret_type
                                    && let Some(v) = &last_val
                                    && let Err(e) = check_type_constraint(
                                        v,
                                        &TypeConstraint::Primitive(expected.clone()),
                                    )
                                {
                                    env_clone.report_stage_error();
                                    let diag = fshell_core::diagnostic::FshDiag::from(e);
                                    let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
                                    return;
                                }
                                // Emit the function's value only when the call
                                // captures it: a bare call produces the body's
                                // output, not the return value. A command that
                                // produced nothing has no value, so an empty list
                                // is not forwarded either: it would reach the
                                // caller as a blank line.
                                if fn_env.is_captured
                                    && let Some(v) = last_val
                                    && v != Val::Null
                                    && !matches!(&v, Val::List(items) if items.is_empty())
                                    && let Some(tx) = &fn_env.output
                                {
                                    let _ = tx.send(PipelinePayload::Data(Arc::new(v)));
                                }
                                // The function's status is its last command's, so
                                // the caller sees it in `$?`.
                                let fn_status = fn_env.exit_code();
                                // Close the body's sink and let the forwarder
                                // flush before the stage completes, so no output
                                // is lost and ordering is preserved.
                                drop(fn_env);
                                let _ = forward.await;
                                env_clone.record_stage_status(fn_status);
                                // Restore inline env vars
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if !builtin_declines
                            && let Some(handler) = env_clone.get_async_builtin(&name)
                        {
                            let handler_span = if span.is_empty() { None } else { Some(span) };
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
                                        let e = crate::builtin_failure(e);
                                        if !e.is_condition_false() && e.reported_status().is_none()
                                        {
                                            let _ = cancel.send(true);
                                        }
                                        let diag = FshDiag::new(e);
                                        env_clone.record_stage_failure(diag.clone());
                                        let _ =
                                            out_tx.send(PipelinePayload::Structured(diag)).await;
                                    }
                                }
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if !builtin_declines
                            && let Some(handler) = env_clone.get_builtin(&name)
                        {
                            let handler_span = if span.is_empty() { None } else { Some(span) };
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
                                        let e = crate::builtin_failure(e);
                                        if !e.is_condition_false() && e.reported_status().is_none()
                                        {
                                            let _ = cancel.send(true);
                                        }
                                        let diag = FshDiag::new(e);
                                        env_clone.record_stage_failure(diag.clone());
                                        let _ =
                                            out_tx.blocking_send(PipelinePayload::Structured(diag));
                                    }
                                }
                                // Restore inline env vars
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if let Some(fallback) = env_clone.get_async_fallback_handler() {
                            let handler_span = if span.is_empty() { None } else { Some(span) };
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
                                    let diag = fshell_core::diagnostic::FshDiag::from(e);
                                    // A command that could not be found is a *reported*
                                    // failure: POSIX keeps running the rest of the
                                    // pipeline and lets its last stage decide the
                                    // status, so only an engine-level failure stops it.
                                    if diag.reported_status().is_none() {
                                        let _ = cancel.send(true);
                                    }
                                    env_clone.report_stage_error_code(
                                        diag.reported_status().unwrap_or(1),
                                    );
                                    env_clone.record_stage_failure(diag.clone());
                                    let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
                                }
                                // Async fallbacks own stage completion, including
                                // process I/O draining. Restore inline variables
                                // only after that completion boundary.
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else if let Some(fallback) = env_clone.get_fallback_handler() {
                            let handler_span = if span.is_empty() { None } else { Some(span) };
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
                                    let diag = fshell_core::diagnostic::FshDiag::from(e);
                                    env_clone.report_stage_error_code(
                                        diag.reported_status().unwrap_or(1),
                                    );
                                    env_clone.record_stage_failure(diag.clone());
                                    let _ = out_tx.blocking_send(PipelinePayload::Structured(diag));
                                }
                                // Restore inline env vars
                                restore_inline_env(&env_clone, saved_env_values, saved_top_values);
                            });
                        } else {
                            return Err(format!("Command not found: {}", name));
                        }
                    }
                }
            }
            PipelineStage::Filter { condition } => {
                let _stage_cancel = cancel_rx.clone();
                let needed = referenced_idents(&condition);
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
                                    if let Val::Map(map) = &*val_arc {
                                        // A referenced identifier is a "column" when it is
                                        // neither a map field nor resolvable from the
                                        // enclosing scope. A record missing such a column
                                        // cannot satisfy the predicate, so drop it instead
                                        // of failing the whole stage.
                                        let mut locals = FxHashMap::default();
                                        let mut missing_column = false;
                                        for k in &needed {
                                            match map.get(&ustr::ustr(k)) {
                                                Some(v) => {
                                                    locals.insert(k.clone(), v.clone());
                                                }
                                                None => {
                                                    let resolvable_outside = base_locals
                                                        .as_ref()
                                                        .is_some_and(|l| l.contains(k))
                                                        || env_clone
                                                            .vars
                                                            .read()
                                                            .contains_key(k.as_str());
                                                    if !resolvable_outside {
                                                        missing_column = true;
                                                        break;
                                                    }
                                                }
                                            }
                                        }
                                        if missing_column {
                                            continue;
                                        }
                                        sub_env.scope.local_vars =
                                            Some(record_scope(locals, base_locals.as_ref()));
                                    } else {
                                        sub_env.scope.local_vars = base_locals.clone();
                                    }
                                    match eval_expr(&condition, &sub_env).await {
                                        Ok(Val::Bool(true)) => {
                                            let _ =
                                                out_tx.send(PipelinePayload::Data(val_arc)).await;
                                        }
                                        Ok(Val::Bool(false)) => {}
                                        Ok(other) => {
                                            // A predicate must be Bool. Silently
                                            // dropping the item (as before) hid
                                            // genuine mistakes; `if` already errors.
                                            let diag = fshell_core::diagnostic::FshDiag::from(
                                                fshell_core::ShellError::new(
                                                    fshell_core::diagnostic::ErrorCode::TypeError,
                                                    format!(
                                                        "filter predicate must evaluate to Bool, got {}",
                                                        other.type_name()
                                                    ),
                                                ),
                                            );
                                            report_stage_diagnostic(&env_clone, &out_tx, diag)
                                                .await;
                                            break;
                                        }
                                        Err(e) => {
                                            report_stage_diagnostic(&env_clone, &out_tx, e.into())
                                                .await;
                                            break;
                                        }
                                    }
                                }
                                PipelinePayload::Bytes(_) if cancelled => continue,
                                PipelinePayload::Bytes(b) => {
                                    let text = String::from_utf8_lossy(&b);
                                    for line in text.lines() {
                                        if line.is_empty() {
                                            continue;
                                        }
                                        let val_arc = Arc::new(Val::String(line.to_string()));
                                        sub_env.scope.local_vars = base_locals.clone();
                                        match eval_expr(&condition, &sub_env).await {
                                            Ok(Val::Bool(true)) => {
                                                let _ = out_tx
                                                    .send(PipelinePayload::Data(val_arc))
                                                    .await;
                                            }
                                            Ok(Val::Bool(false)) => {}
                                            Ok(other) => {
                                                let diag = fshell_core::diagnostic::FshDiag::from(
                                                    fshell_core::ShellError::new(
                                                        fshell_core::diagnostic::ErrorCode::TypeError,
                                                        format!(
                                                            "filter predicate must evaluate to Bool, got {}",
                                                            other.type_name()
                                                        ),
                                                    ),
                                                );
                                                report_stage_diagnostic(&env_clone, &out_tx, diag)
                                                    .await;
                                                break;
                                            }
                                            Err(e) => {
                                                report_stage_diagnostic(
                                                    &env_clone,
                                                    &out_tx,
                                                    e.into(),
                                                )
                                                .await;
                                                break;
                                            }
                                        }
                                    }
                                }
                                PipelinePayload::Structured(d) => {
                                    let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Map { projections } => {
                let needed: FxHashSet<String> =
                    projections.iter().flat_map(referenced_idents).collect();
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
                                    if let Val::Map(map) = &*val_arc {
                                        if needed.is_empty() {
                                            sub_env.scope.local_vars = base_locals.clone();
                                        } else {
                                            let mut locals = FxHashMap::default();
                                            for (k, v) in map {
                                                if needed.contains(k.as_str()) {
                                                    locals.insert(k.to_string(), v.clone());
                                                }
                                            }
                                            sub_env.scope.local_vars =
                                                Some(record_scope(locals, base_locals.as_ref()));
                                        }
                                    } else {
                                        sub_env.scope.local_vars = base_locals.clone();
                                    }
                                    let mut new_map = indexmap::IndexMap::with_hasher(
                                        fshell_hash::FxBuildHasher::default(),
                                    );
                                    let mut err = None;
                                    for (col_idx, proj) in projections.iter().enumerate() {
                                        match eval_expr(proj, &sub_env).await {
                                            Ok(val) => {
                                                let key_name = match proj {
                                                    Expr::Variable(name) => name.clone(),
                                                    Expr::Ident(ident) => ident.clone(),
                                                    Expr::MemberAccess { member, .. } => {
                                                        member.clone()
                                                    }
                                                    _ => format!("col_{}", col_idx),
                                                };
                                                new_map.insert(ustr::ustr(&key_name), val);
                                            }
                                            Err(e) => {
                                                err = Some(e);
                                                break;
                                            }
                                        }
                                    }
                                    if let Some(e) = err {
                                        report_stage_diagnostic(&env_clone, &out_tx, e.into())
                                            .await;
                                        break;
                                    } else {
                                        let _ = out_tx
                                            .send(PipelinePayload::Data(Arc::new(Val::Map(
                                                new_map,
                                            ))))
                                            .await;
                                    }
                                }
                                PipelinePayload::Bytes(b) => {
                                    // Boundary conversion: raw bytes -> line-split string Vals.
                                    forward_bytes_as_lines(&out_tx, &b).await;
                                }
                                PipelinePayload::Structured(d) => {
                                    let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Sort { column, descending } => {
                let sort_max_items = env.options.read().sort_max_items;
                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        let mut items = Vec::new();
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(val_arc) => {
                                    if items.len() >= sort_max_items {
                                        env_clone.report_stage_error();
                                        // Sort what we have so far and send it
                                        items.sort_by(|a: &Arc<Val>, b: &Arc<Val>| {
                                            let val_a = match &**a {
                                                Val::Map(map) => map
                                                    .get(&ustr::ustr(&column))
                                                    .unwrap_or(&Val::Null),
                                                _ => &Val::Null,
                                            };
                                            let val_b = match &**b {
                                                Val::Map(map) => map
                                                    .get(&ustr::ustr(&column))
                                                    .unwrap_or(&Val::Null),
                                                _ => &Val::Null,
                                            };
                                            let cmp = cmp_vals(val_a, val_b);
                                            if descending { cmp.reverse() } else { cmp }
                                        });
                                        for item in items.drain(..) {
                                            let _ = out_tx.send(PipelinePayload::Data(item)).await;
                                        }
                                        let _ = out_tx
                                            .send(PipelinePayload::Structured(
                                                format!(
                                                    "sort: too many items (limit {})",
                                                    sort_max_items
                                                )
                                                .into(),
                                            ))
                                            .await;
                                        // Drain remaining input to avoid back-pressure deadlock
                                        while rx.recv().await.is_some() {}
                                        return;
                                    }
                                    items.push(val_arc);
                                }
                                PipelinePayload::Bytes(b) => {
                                    let text = String::from_utf8_lossy(&b);
                                    for line in text.lines() {
                                        if !line.is_empty() {
                                            items.push(Arc::new(Val::String(line.to_string())));
                                        }
                                    }
                                }
                                PipelinePayload::Structured(d) => {
                                    let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                }
                            }
                        }
                        items.sort_by(|a, b| {
                            let val_a = match &**a {
                                Val::Map(map) => {
                                    map.get(&ustr::ustr(&column)).unwrap_or(&Val::Null)
                                }
                                other => other,
                            };
                            let val_b = match &**b {
                                Val::Map(map) => {
                                    map.get(&ustr::ustr(&column)).unwrap_or(&Val::Null)
                                }
                                other => other,
                            };
                            let cmp = cmp_vals(val_a, val_b);
                            if descending { cmp.reverse() } else { cmp }
                        });
                        for item in items {
                            let _ = out_tx.send(PipelinePayload::Data(item)).await;
                        }
                    }
                });
            }
            PipelineStage::Mark { pattern } => {
                let no_color = !env_clone.options.read().error_color;
                let is_tty = crate::is_stdout_a_tty();
                let use_color = is_tty && !no_color;
                spawn_stage!(async move {
                    let pat_val = match eval_expr(&pattern, &env_clone).await {
                        Ok(Val::String(s)) => s,
                        Ok(other) => other.to_text(),
                        Err(e) => {
                            env_clone.report_stage_error();
                            let _ = out_tx
                                .send(PipelinePayload::Structured(e.to_string().into()))
                                .await;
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
                                PipelinePayload::Bytes(b) => {
                                    // Boundary conversion: raw bytes -> line-split string Vals.
                                    forward_bytes_as_lines(&out_tx, &b).await;
                                }
                                PipelinePayload::Structured(d) => {
                                    let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                }
                            }
                        }
                    }
                });
            }
            PipelineStage::Count => {
                spawn_stage!(async move {
                    let mut count = 0i64;
                    // Byte streams are line-oriented; a chunk that does not end in a
                    // newline still contributes a final (possibly partial) line.
                    let mut byte_newlines = 0i64;
                    let mut byte_any = false;
                    let mut bytes_end_in_newline = true;
                    if let Some(mut rx) = current_rx {
                        while let Some(payload) = rx.recv().await {
                            if env_clone.pipeline_cancelled() {
                                break;
                            }
                            match payload {
                                PipelinePayload::Data(_) => {
                                    count += 1;
                                }
                                PipelinePayload::Bytes(b) => {
                                    if let Some(&last) = b.last() {
                                        byte_any = true;
                                        byte_newlines +=
                                            b.iter().filter(|&&byte| byte == b'\n').count() as i64;
                                        bytes_end_in_newline = last == b'\n';
                                    }
                                }
                                PipelinePayload::Structured(d) => {
                                    let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                }
                            }
                        }
                    }
                    if byte_any {
                        count += byte_newlines + i64::from(!bytes_end_in_newline);
                    }
                    // `count` always emits a single integer, even with no upstream.
                    let _ = out_tx
                        .send(PipelinePayload::Data(Arc::new(Val::Int(count))))
                        .await;
                });
            }
            PipelineStage::Hash { mode, per_record } => {
                if let fshell_core::HashMode::Xof(len) = mode
                    && len > fshell_core::MAX_HASH_XOF_OUTPUT_BYTES
                {
                    return Err(format!(
                        "XOF output length exceeds the {} byte shell limit",
                        fshell_core::MAX_HASH_XOF_OUTPUT_BYTES
                    ));
                }
                spawn_stage!(async move {
                    if let Some(mut rx) = current_rx {
                        if per_record {
                            while let Some(payload) = rx.recv().await {
                                if env_clone.pipeline_cancelled() {
                                    break;
                                }
                                match payload {
                                    PipelinePayload::Data(mut val_arc) => {
                                        let mut hasher = match mode {
                                            fshell_core::HashMode::Hash256 => {
                                                fshell_hash::Hasher::new(0x00, 16)
                                            }
                                            fshell_core::HashMode::Hash512 => {
                                                fshell_hash::Hasher::new(0x04, 16)
                                            }
                                            fshell_core::HashMode::Xof(_) => {
                                                fshell_hash::Hasher::new(0x02, 16)
                                            }
                                        };
                                        let output_len = match mode {
                                            fshell_core::HashMode::Hash256 => 32,
                                            fshell_core::HashMode::Hash512 => 64,
                                            fshell_core::HashMode::Xof(len) => len,
                                        };
                                        match val_arc.as_ref() {
                                            Val::Blob(bytes) => hasher.update(bytes),
                                            value => {
                                                if let Ok(bytes) = serde_json::to_vec(value) {
                                                    hasher.update(&bytes);
                                                }
                                            }
                                        }
                                        let digest = hasher.finalize(output_len);
                                        let mut hash_hex = String::with_capacity(digest.len() * 2);
                                        for b in digest {
                                            hash_hex.push_str(&format!("{:02x}", b));
                                        }

                                        let val = Arc::make_mut(&mut val_arc);
                                        match val {
                                            Val::Map(m) => {
                                                m.insert(
                                                    ustr::ustr("_hash"),
                                                    Val::String(hash_hex),
                                                );
                                            }
                                            other => {
                                                let mut new_m =
                                                    fshell_core::FxIndexMap::with_hasher(
                                                        fshell_hash::FxBuildHasher::default(),
                                                    );
                                                new_m.insert(ustr::ustr("value"), other.clone());
                                                new_m.insert(
                                                    ustr::ustr("_hash"),
                                                    Val::String(hash_hex),
                                                );
                                                *other = Val::Map(new_m);
                                            }
                                        }

                                        if out_tx
                                            .send(PipelinePayload::Data(val_arc))
                                            .await
                                            .is_err()
                                        {
                                            break;
                                        }
                                    }
                                    PipelinePayload::Bytes(b) => {
                                        let mut hasher = match mode {
                                            fshell_core::HashMode::Hash256 => {
                                                fshell_hash::Hasher::new(0x00, 16)
                                            }
                                            fshell_core::HashMode::Hash512 => {
                                                fshell_hash::Hasher::new(0x04, 16)
                                            }
                                            fshell_core::HashMode::Xof(_) => {
                                                fshell_hash::Hasher::new(0x02, 16)
                                            }
                                        };
                                        let output_len = match mode {
                                            fshell_core::HashMode::Hash256 => 32,
                                            fshell_core::HashMode::Hash512 => 64,
                                            fshell_core::HashMode::Xof(len) => len,
                                        };
                                        hasher.update(&b);
                                        let digest = hasher.finalize(output_len);
                                        let hash_hex = digest
                                            .iter()
                                            .map(|x| format!("{:02x}", x))
                                            .collect::<String>();
                                        let mut m = fshell_core::FxIndexMap::with_hasher(
                                            fshell_hash::FxBuildHasher::default(),
                                        );
                                        m.insert(ustr::ustr("_hash"), Val::String(hash_hex));
                                        m.insert(
                                            ustr::ustr("_bytes_len"),
                                            Val::Int(b.len() as i64),
                                        );
                                        let _ = out_tx
                                            .send(PipelinePayload::Data(Arc::new(Val::Map(m))))
                                            .await;
                                    }
                                    PipelinePayload::Structured(d) => {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                    }
                                }
                            }
                        } else {
                            let mut count = 0;
                            let mut hasher = match mode {
                                fshell_core::HashMode::Hash256 => {
                                    fshell_hash::Hasher::new(0x00, 16)
                                }
                                fshell_core::HashMode::Hash512 => {
                                    fshell_hash::Hasher::new(0x04, 16)
                                }
                                fshell_core::HashMode::Xof(_) => fshell_hash::Hasher::new(0x02, 16),
                            };
                            let output_len = match mode {
                                fshell_core::HashMode::Hash256 => 32,
                                fshell_core::HashMode::Hash512 => 64,
                                fshell_core::HashMode::Xof(len) => len,
                            };

                            while let Some(payload) = rx.recv().await {
                                if env_clone.pipeline_cancelled() {
                                    break;
                                }
                                match payload {
                                    PipelinePayload::Data(val_arc) => {
                                        count += 1;
                                        match val_arc.as_ref() {
                                            Val::Blob(bytes) => hasher.update(bytes),
                                            value => {
                                                if let Ok(bytes) = serde_json::to_vec(value) {
                                                    hasher.update(&bytes);
                                                }
                                            }
                                        }
                                    }
                                    PipelinePayload::Bytes(b) => {
                                        // Whole-stream mode hashes the raw bytes; it
                                        // must not forward them unhashed.
                                        hasher.update(&b);
                                    }
                                    PipelinePayload::Structured(d) => {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                    }
                                }
                            }

                            let digest = hasher.finalize(output_len);
                            let mut hash_hex = String::with_capacity(digest.len() * 2);
                            for b in digest {
                                hash_hex.push_str(&format!("{:02x}", b));
                            }

                            let mut m = fshell_core::FxIndexMap::with_hasher(
                                fshell_hash::FxBuildHasher::default(),
                            );
                            m.insert(ustr::ustr("_count"), Val::Int(count));
                            m.insert(ustr::ustr("_hash"), Val::String(hash_hex));

                            let _ = out_tx
                                .send(PipelinePayload::Data(Arc::new(Val::Map(m))))
                                .await;
                        }
                    }
                });
            }
            PipelineStage::Limit { amount } => {
                let limit_val = eval_expr(&amount, &env_clone).await?;
                let limit_count = match limit_val {
                    Val::Int(i) if i >= 0 => i as usize,
                    other => {
                        return Err(format!(
                            "limit amount must be a positive integer, got {:?}",
                            other
                        ));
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
                                    PipelinePayload::Bytes(b) => {
                                        let text = String::from_utf8_lossy(&b);
                                        for line in text.lines() {
                                            if yielded >= limit_count {
                                                break;
                                            }
                                            if !line.is_empty() {
                                                if out_tx
                                                    .send(PipelinePayload::Data(Arc::new(
                                                        Val::String(line.to_string()),
                                                    )))
                                                    .await
                                                    .is_err()
                                                {
                                                    break;
                                                }
                                                yielded += 1;
                                            }
                                        }
                                    }
                                    PipelinePayload::Structured(d) => {
                                        if out_tx
                                            .send(PipelinePayload::Structured(d))
                                            .await
                                            .is_err()
                                        {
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
                                                env_clone.report_stage_error();
                                                let _ = out_tx.send(PipelinePayload::Structured(
                                                        format!("traverse edge label must evaluate to a string, got {:?}", other).into()
                                                    )).await;
                                                break;
                                            }
                                            Err(e) => {
                                                env_clone.report_stage_error();
                                                let _ = out_tx
                                                    .send(PipelinePayload::Structured(
                                                        e.to_string().into(),
                                                    ))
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
                                        env_clone.report_stage_error();
                                        let _ = out_tx
                                            .send(PipelinePayload::Structured(
                                                "traverse operator requires ObjectGraph inputs"
                                                    .to_string()
                                                    .into(),
                                            ))
                                            .await;
                                        break;
                                    }
                                },
                                PipelinePayload::Bytes(_) if cancelled => continue,
                                PipelinePayload::Bytes(b) => {
                                    // Boundary conversion: raw bytes -> line-split string Vals.
                                    forward_bytes_as_lines(&out_tx, &b).await;
                                }
                                PipelinePayload::Structured(d) => {
                                    let _ = out_tx.send(PipelinePayload::Structured(d)).await;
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
                    let local_fields = Arc::new(Mutex::new(None));
                    let lf_clone = local_fields.clone();

                    run_document_boundary(
                        current_rx,
                        out_tx,
                        &env_clone,
                        decode_csv_records,
                        move |val: Val| match val {
                            Val::Map(map) => {
                                let mut wtr = csv::Writer::from_writer(Vec::new());
                                let fields = {
                                    let mut guard = lf_clone.lock();
                                    if guard.is_none() {
                                        let f = Arc::new(
                                            map.keys()
                                                .map(|k| k.to_string())
                                                .collect::<Vec<String>>(),
                                        );
                                        wtr.write_record(&*f)
                                            .map_err(|e| format!("CSV header error: {e}"))?;
                                        *guard = Some(f);
                                    }
                                    guard
                                        .as_ref()
                                        .cloned()
                                        .ok_or_else(|| "CSV headers not initialized".to_string())?
                                };
                                let row: Vec<String> = fields
                                    .iter()
                                    .map(|k| {
                                        map.get(&ustr(k)).map(|v| v.to_text()).unwrap_or_default()
                                    })
                                    .collect();
                                wtr.write_record(&row)
                                    .map_err(|e| format!("CSV row error: {e}"))?;
                                let data = wtr
                                    .into_inner()
                                    .map_err(|e| format!("CSV flush error: {e}"))?;
                                Ok(PipelinePayload::Data(Arc::new(Val::String(
                                    String::from_utf8_lossy(&data).to_string(),
                                ))))
                            }
                            Val::List(items) => {
                                let mut wtr = csv::Writer::from_writer(Vec::new());
                                let mut fields: Option<Arc<Vec<String>>> = None;
                                for item in items {
                                    let map = match item {
                                        Val::Map(m) => m,
                                        other => {
                                            return Err(format!(
                                                "@csv: expected all list items to be Map, got {}",
                                                other.type_name()
                                            ));
                                        }
                                    };
                                    if fields.is_none() {
                                        let mut guard = lf_clone.lock();
                                        if guard.is_none() {
                                            let f = Arc::new(
                                                map.keys()
                                                    .map(|k| k.to_string())
                                                    .collect::<Vec<String>>(),
                                            );
                                            wtr.write_record(&*f)
                                                .map_err(|e| format!("CSV header: {e}"))?;
                                            *guard = Some(f);
                                        }
                                        fields = guard.as_ref().cloned();
                                    }
                                    let f = fields.as_ref().ok_or_else(|| {
                                        "CSV list headers not initialized".to_string()
                                    })?;
                                    let row: Vec<String> = f
                                        .iter()
                                        .map(|k| {
                                            map.get(&ustr(k))
                                                .map(|v| v.to_text())
                                                .unwrap_or_default()
                                        })
                                        .collect();
                                    wtr.write_record(&row)
                                        .map_err(|e| format!("CSV row: {e}"))?;
                                }
                                let data =
                                    wtr.into_inner().map_err(|e| format!("CSV flush: {e}"))?;
                                Ok(PipelinePayload::Data(Arc::new(Val::String(
                                    String::from_utf8_lossy(&data).to_string(),
                                ))))
                            }
                            other => Err(format!(
                                "@csv: expected Map or List, got {}",
                                other.type_name()
                            )),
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
                                    PipelinePayload::Structured(d) => {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                    }
                                }
                            }
                        }
                        if items.len() >= 100_000 {
                            eprintln!("warning: @table capped at 100,000 records");
                        }
                        let mut rendered = render_table(&items);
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
                                    PipelinePayload::Structured(d) => {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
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
                                    PipelinePayload::Structured(d) => {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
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
                                eprintln!("inspect error: {e}");
                            }
                        } else if let Some(handler) = env_for_inspect
                            .get_builtin("inspect")
                            .or_else(|| env_for_inspect.get_builtin("explore"))
                        {
                            let _ = (handler)(
                                None,
                                vec![Val::List(items)],
                                &env_for_inspect,
                                out_tx,
                                None,
                            );
                        } else {
                            let rendered = render_table(&items);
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
                                            .send(PipelinePayload::Structured(
                                                fshell_core::diagnostic::FshDiag::new(
                                                    fshell_core::diagnostic::StderrStream(
                                                        val_arc.to_text(),
                                                    ),
                                                ),
                                            ))
                                            .await;
                                    } else if dst_fd == -1 {
                                        // N>&-: close fd N -> drop the payload silently
                                    } else {
                                        // Default forward
                                        let _ = out_tx.send(PipelinePayload::Data(val_arc)).await;
                                    }
                                }
                                PipelinePayload::Bytes(b) => {
                                    // Boundary conversion: raw bytes -> line-split string Vals.
                                    forward_bytes_as_lines(&out_tx, &b).await;
                                }
                                PipelinePayload::Structured(d) => {
                                    if src_fd == 2 && dst_fd == 1 {
                                        // `2>&1`: merge stderr into stdout as data so
                                        // downstream stages actually see it. (Leaving
                                        // it Structured made this a no-op.)
                                        let _ = out_tx
                                            .send(PipelinePayload::Data(Arc::new(Val::String(
                                                d.to_string(),
                                            ))))
                                            .await;
                                    } else if src_fd == 1 && dst_fd == 2 {
                                        // 1>&2: stdout to stderr -> forward as Structured
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
                                    } else if dst_fd == -1 {
                                        // N>&-: close fd N -> drop
                                    } else {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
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
                        env_clone.report_stage_error();
                        let _ = out_tx
                            .send(PipelinePayload::Structured(
                                format!("redirect target must be a string path, got {:?}", other)
                                    .into(),
                            ))
                            .await;
                        continue;
                    }
                    Err(e) => {
                        env_clone.report_stage_error();
                        let _ = out_tx
                            .send(PipelinePayload::Structured(
                                format!("redirect path evaluation error: {}", e).into(),
                            ))
                            .await;
                        continue;
                    }
                };
                let path_buf = env_clone.resolve_path(&path_val);
                if let Err(e) = env_clone
                    .enforce_capability("write_redirect", CapAction::WriteFile(path_buf.clone()))
                {
                    env_clone.report_stage_error();
                    let _ = out_tx.send(PipelinePayload::Structured(e.into())).await;
                    continue;
                }
                let noclobber = env_clone.options.read().noclobber;
                let is_dev_null = path_val == "/dev/null"
                    || path_val.ends_with('/') && path_val.trim_end_matches('/') == "/dev/null";
                if noclobber && !append && !is_dev_null && path_buf.exists() {
                    env_clone.report_stage_error();
                    let _ = out_tx
                        .send(PipelinePayload::Structured(
                            format!("noclobber: file '{}' already exists", path_val).into(),
                        ))
                        .await;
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
                            let diag = FshDiag::from(fshell_core::ShellError::new(
                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                format!("failed to open redirect target '{}': {}", path_val, e),
                            ));
                            env_clone.record_stage_failure(diag.clone());
                            let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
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
                                        if let Val::Blob(b) = &*val {
                                            if let Err(e) = file.write_all(b).await {
                                                env_clone.report_stage_error();
                                                let _ = out_tx
                                                    .send(PipelinePayload::Structured(
                                                        format!("redirect write error: {}", e)
                                                            .into(),
                                                    ))
                                                    .await;
                                                return;
                                            }
                                            continue;
                                        }
                                        let text = val.to_text();
                                        if let Err(e) = file.write_all(text.as_bytes()).await {
                                            env_clone.report_stage_error();
                                            let _ = out_tx
                                                .send(PipelinePayload::Structured(
                                                    format!("redirect write error: {}", e).into(),
                                                ))
                                                .await;
                                            return;
                                        }
                                        if !text.ends_with('\n')
                                            && let Err(e) = file.write_all(b"\n").await
                                        {
                                            env_clone.report_stage_error();
                                            let _ = out_tx
                                                .send(PipelinePayload::Structured(
                                                    format!("redirect write error: {}", e).into(),
                                                ))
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
                                            env_clone.report_stage_error();
                                            let _ = out_tx
                                                .send(PipelinePayload::Structured(
                                                    format!("redirect write error: {}", e).into(),
                                                ))
                                                .await;
                                            return;
                                        }
                                    } else {
                                        let _ = out_tx.send(PipelinePayload::Bytes(b)).await;
                                    }
                                }
                                PipelinePayload::Structured(d) => {
                                    if redirect_stderr {
                                        let err_str = d.to_string();
                                        if let Err(e) = file.write_all(err_str.as_bytes()).await {
                                            env_clone.report_stage_error();
                                            let _ = out_tx
                                                .send(PipelinePayload::Structured(
                                                    format!("redirect write error: {}", e).into(),
                                                ))
                                                .await;
                                            return;
                                        }
                                        if let Err(e) = file.write_all(b"\n").await {
                                            let _ = out_tx
                                                .send(PipelinePayload::Structured(
                                                    format!("redirect write error: {}", e).into(),
                                                ))
                                                .await;
                                            return;
                                        }
                                    } else {
                                        let _ = out_tx.send(PipelinePayload::Structured(d)).await;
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
                        env_clone.report_stage_error();
                        let _ = out_tx
                            .send(PipelinePayload::Structured(
                                format!(
                                    "input redirect target must be a string path, got {:?}",
                                    other
                                )
                                .into(),
                            ))
                            .await;
                        continue;
                    }
                    Err(e) => {
                        env_clone.report_stage_error();
                        let _ = out_tx
                            .send(PipelinePayload::Structured(
                                format!("input redirect path evaluation error: {}", e).into(),
                            ))
                            .await;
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
                    env_clone.report_stage_error();
                    let _ = out_tx.send(PipelinePayload::Structured(e.into())).await;
                    continue;
                }

                let is_dev_null = path_str == "/dev/null"
                    || (path_str.ends_with('/') && path_str.trim_end_matches('/') == "/dev/null");
                if is_dev_null {
                    current_rx = Some(stage_rx);
                    continue;
                }

                let wants_bytes = env_clone.downstream_input() == crate::InputPreference::Bytes;
                spawn_stage!(async move {
                    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
                    match tokio::fs::File::open(&path_buf).await {
                        // A byte reader (an external utility) gets the file
                        // exactly as stored, not re-framed into lines.
                        Ok(mut file) if wants_bytes => {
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
                        Ok(file) => {
                            let mut reader = tokio::io::BufReader::new(file);
                            let mut buf = Vec::new();
                            while let Ok(n) = reader.read_until(b'\n', &mut buf).await {
                                if n == 0 {
                                    break;
                                }
                                if env_clone.pipeline_cancelled() {
                                    break;
                                }
                                let val = match std::str::from_utf8(&buf) {
                                    Ok(s) => Val::String(
                                        s.trim_end_matches(&['\r', '\n'][..]).to_string(),
                                    ),
                                    Err(_) => Val::Blob(buf.clone()),
                                };
                                buf.clear();
                                if crate::send_with_backpressure(
                                    &env_clone,
                                    &out_tx,
                                    PipelinePayload::Data(Arc::new(val)),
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
                            let diag = FshDiag::from(fshell_core::ShellError::new(
                                fshell_core::diagnostic::ErrorCode::RedirectionFailed,
                                format!("< {}: {}", path_str, e),
                            ));
                            env_clone.record_stage_failure(diag.clone());
                            let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
                        }
                    }
                });
            }
            PipelineStage::Heredoc { content, .. } => {
                let heredoc_val = match eval_expr(&content, &env_clone).await {
                    Ok(v) => v,
                    Err(e) => {
                        env_clone.report_stage_error();
                        let _ = out_tx
                            .send(PipelinePayload::Structured(
                                format!("heredoc evaluation error: {}", e).into(),
                            ))
                            .await;
                        current_rx = Some(stage_rx);
                        continue;
                    }
                };
                let text = match heredoc_val {
                    Val::String(s) => s,
                    other => other.to_text(),
                };
                spawn_stage!(async move {
                    for line in text.lines() {
                        if env_clone.pipeline_cancelled() {
                            break;
                        }
                        let val = Val::String(line.to_string());
                        if crate::send_with_backpressure(
                            &env_clone,
                            &out_tx,
                            PipelinePayload::Data(Arc::new(val)),
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                });
            }
            PipelineStage::HereString { content } => {
                let hs_val = match eval_expr(&content, &env_clone).await {
                    Ok(v) => v,
                    Err(e) => {
                        env_clone.report_stage_error();
                        let _ = out_tx
                            .send(PipelinePayload::Structured(
                                format!("here-string evaluation error: {}", e).into(),
                            ))
                            .await;
                        current_rx = Some(stage_rx);
                        continue;
                    }
                };
                let mut text = match hs_val {
                    Val::String(s) => s,
                    other => other.to_text(),
                };
                // Bash adds a trailing newline if not present
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                // Here-string is single string (may contain newlines); send as one item without trailing \n for pipeline consistency
                let send_text = text.trim_end_matches('\n').to_string();
                spawn_stage!(async move {
                    let _ = crate::send_with_backpressure(
                        &env_clone,
                        &out_tx,
                        PipelinePayload::Data(Arc::new(Val::String(send_text))),
                    )
                    .await;
                });
            }
        }
        // This stage's output reaches the next consumer as data only: diagnostics
        // are forked onto the diagnostic channel here, before anything downstream
        // can consume or drop them. Redirection still decides where that text
        // goes — at the route stage — but never whether the failure happened.
        if !is_last {
            let (data_tx, data_rx) = tokio::sync::mpsc::channel(pipeline_channel_size(env));
            if stage_is_output_route {
                // The route already consumed everything upstream could report.
                // Its own diagnostics go to the statement boundary; cloning the
                // diagnostics channel here would make the route wait for a
                // sender it is itself keeping alive.
                let boundary_tx = tx.clone();
                spawn_stage!(async move {
                    while let Some(payload) = stage_rx.recv().await {
                        let sent = match payload {
                            PipelinePayload::Structured(diag) => {
                                boundary_tx.send(PipelinePayload::Structured(diag)).await
                            }
                            data => data_tx.send(data).await,
                        };
                        if sent.is_err() {
                            break;
                        }
                    }
                });
            } else {
                let fork_diag_tx = diag_tx.clone();
                spawn_stage!(async move {
                    while let Some(payload) = stage_rx.recv().await {
                        let sent = match payload {
                            PipelinePayload::Structured(diag) => {
                                fork_diag_tx.send(PipelinePayload::Structured(diag)).await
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
    drop(diag_tx);

    // No output boundary was planned, so the diagnostics go to the default
    // destination — the stream the caller drains, which is where a route stage
    // would have sent them anyway.
    if let Some(mut diagnostics) = diag_rx {
        let default_tx = tx.clone();
        spawn_stage!(async move {
            while let Some(payload) = diagnostics.recv().await {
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
pub async fn run_script(input: &str, env: &Env) -> Result<Flow, EngineError> {
    let invocation = env.begin_invocation();
    let result = run_script_inner(input, &invocation).await;
    env.finish_invocation(&invocation);
    result
}

async fn run_script_inner(input: &str, env: &Env) -> Result<Flow, EngineError> {
    let mode = env.options.read().interp_mode;
    if mode == crate::frontend::InterpMode::Posix {
        crate::frontend::trace_engine("posix", crate::frontend::reason::EXPLICIT_POSIX);
        return crate::frontend::run_posix(input, env).await;
    }

    let mut parser = Parser::new(input);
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

    if crate::posix_handler().is_some()
        && matches!(
            crate::classify_posix(input),
            Some(crate::PosixSyntax::Complete)
        )
    {
        crate::frontend::trace_engine("posix", crate::frontend::reason::SHELL_SYNTAX);
        return crate::frontend::run_posix(input, env).await;
    }

    // Not valid shell and no native marker: the native grammar owns constructs
    // such as `for x in [1, 2] { ... }`.
    let stmts = parsed.map_err(EngineError::from)?;
    crate::frontend::trace_engine("native", crate::frontend::reason::NATIVE_SYNTAX);
    run_native_statements(&stmts, input, env).await
}

async fn run_native_statements(
    stmts: &[Stmt],
    input: &str,
    env: &Env,
) -> Result<Flow, EngineError> {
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
) -> Result<Flow, EngineError> {
    let input = source.unwrap_or_default();
    for stmt in stmts {
        let xtrace = env.options.read().xtrace;
        if xtrace {
            let mut current = stmt;
            let mut span_opt = None;
            while let Stmt::Spanned { stmt: inner, span } = current {
                span_opt = Some(*span);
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
        // rows and command breakdown is impossible. Disabled profilers pay a
        // single uncontended lock check and get None back.
        let _stmt_guard = crate::profiler::ProfilerState::guard(
            &env.profiler,
            &stmt_label(stmt),
            crate::profiler::ProfilerCategory::Source,
        );
        match run_script_stmt(stmt, env).await {
            Err(e) => {
                env.set_last_error_with_source(
                    FshDiag::new(e.clone()),
                    input.to_string(),
                    "script".to_string(),
                );
                return Err(e);
            }
            Ok(Flow::Normal) | Ok(Flow::ConditionFalse) => {}
            Ok(flow @ Flow::Break) | Ok(flow @ Flow::Continue) | Ok(flow @ Flow::Return(_)) => {
                let msg = flow
                    .stray_message()
                    .unwrap_or_else(|| "control flow".to_string());
                return Err(EngineError::Generic {
                    message: format!("stray `{msg}` at top level"),
                    span: None,
                });
            }
            Ok(Flow::Exit(code)) => return Ok(Flow::Exit(code)),
        }
    }
    Ok(Flow::Normal)
}

/// Record the same typed diagnostic that the stage sends. The statement's
/// finalizer must retain it even when a capture or redirect owns the output.
async fn report_stage_diagnostic(env: &Env, out_tx: &PipeSender, diag: FshDiag) {
    env.record_stage_failure(diag.clone());
    let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
}

/// Report a hard error from a function body to the function's output stream and
/// mark the stage failed.
async fn report_function_error(env: &Env, out_tx: &PipeSender, error: EngineError) {
    env.report_stage_error();
    let diag = fshell_core::diagnostic::FshDiag::from(error);
    let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
}

/// Report a control transfer that reached a function body where it has no
/// meaning (`break`/`continue` at the top level of a function).
async fn report_function_stray(env: &Env, out_tx: &PipeSender, flow: Flow) {
    env.report_stage_error();
    let msg = flow
        .stray_message()
        .unwrap_or_else(|| "control flow".to_string());
    let diag = fshell_core::diagnostic::FshDiag::from(fshell_core::ShellError::new(
        fshell_core::diagnostic::ErrorCode::InternalError,
        format!("stray `{msg}` in pipeline function"),
    ));
    let _ = out_tx.send(PipelinePayload::Structured(diag)).await;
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
) -> Result<Flow, EngineError> {
    // The pipeline's stages record into this ledger, on a clone so a pipeline
    // nested inside it cannot displace their slots. It is scratch, not `$?`: the
    // committed status survives until the finalizer replaces it, so expansion
    // during this pipeline still reads the previously completed command.
    let outcomes = crate::execution::PipelineOutcomes::new();
    let mut pipeline_env = env.clone();
    pipeline_env.attach_stage(outcomes.clone(), crate::execution::Slot::Boundary);

    let mut rx = spawn_pipeline_stream(pipeline, &pipeline_env);
    let mut failures: Vec<crate::PipelineFailure> = Vec::new();
    while let Some(payload) = rx.recv().await {
        // With a sink set, the output belongs to the caller (a captured
        // substitution): forward it there instead of writing to stdout.
        if let Some(sink) = &env.output {
            let _ = sink.send(payload);
            continue;
        }
        match payload {
            PipelinePayload::Data(v) => crate::eval::write_val_stdout(&v),
            PipelinePayload::Bytes(b) => {
                use std::io::Write;
                fshell_tty::mark_cursor_state_unknown_for_stdout_output(&b);
                let _ = std::io::stdout().write_all(&b);
            }
            PipelinePayload::Structured(d) => {
                // Command stderr stream content is output, not failure.
                if let Some(bytes) = d.stderr_bytes() {
                    crate::write_stderr_bytes(bytes);
                } else if let Some(text) = d.stderr_text() {
                    crate::write_stderr_stream(&text);
                } else {
                    crate::render_stage_diag(env, &d);
                    failures.push(crate::classify_diag(d));
                }
            }
        }
    }
    let pipefail = env.options.read().pipefail;
    let outcome = crate::pipeline_finalize(&outcomes, failures, pipefail);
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

pub(crate) fn run_script_stmt<'a>(
    stmt: &'a Stmt,
    env: &'a Env,
) -> Pin<Box<dyn Future<Output = Result<Flow, EngineError>> + Send + 'a>> {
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
                    if val != Val::Null && !matches!(val, Val::Bool(_)) {
                        println!("{}", val.to_text());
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
                        crate::eval::publish_completion(stmt, env);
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
        EngineError::VariableNotFound {
            name: "missing_field".into(),
            span: Some((7, 13).into()),
        }
    }

    fn assert_error(error: &EngineError) {
        assert!(
            matches!(error, EngineError::VariableNotFound { name, span: Some(span) } if name == "missing_field" && *span == (7, 13).into()),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn stream_and_finalizer_keep_the_same_error_type_and_span() {
        let (env, outcomes) = context();
        let (tx, mut rx) = tokio::sync::mpsc::channel(1);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            report_stage_diagnostic(&env, &tx, error().into()),
        )
        .await
        .expect("diagnostic send deadline");
        let PipelinePayload::Structured(diag) = rx.recv().await.expect("diagnostic") else {
            unreachable!("expected diagnostic")
        };
        assert_error(
            diag.report
                .downcast_ref::<EngineError>()
                .expect("typed error"),
        );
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
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        drop(rx);
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            report_stage_diagnostic(&env, &tx, error().into()),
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
