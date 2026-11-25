// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The fields of the records each stage of a pipeline receives, worked out
//! before the pipeline runs.
//!
//! A builtin whose contract declares a schema says which fields its records
//! may carry. Following them through `map` and the
//! stages that pass records on unchanged gives the fields every later stage
//! receives, so a stage naming a field none of them carries is rejected
//! before any stage starts: such a `sort` would order nothing, such a `map`
//! would fill a column with nulls, and such a `filter` would drop every
//! record. Wherever the shape is not known the pipeline is not checked.

use crate::pipeline::{binds_outside_record, projection_column, referenced_idents};
use crate::{EngineError, Env};
use fshell_core::diagnostic::{Applicability, Diagnostic, Edit, Fix};
use fshell_core::span::SpanRange;
use fshell_core::{Expr, Pipeline, PipelineStage, StringPart, Val};
use fxhash::FxHashSet;
use std::sync::Arc;

/// The fields of the records leaving `pipeline`, when they are known.
pub fn output_fields(pipeline: &Pipeline, env: &Env) -> Option<Vec<String>> {
    walk(pipeline, env, &FxHashSet::default()).ok().flatten()
}

/// Reject `pipeline` when one of its stages names a field that none of the
/// records reaching it carries.
pub fn check(pipeline: &Pipeline, env: &Env) -> Result<(), Diagnostic> {
    walk(pipeline, env, &FxHashSet::default()).map(|_| ())
}

/// [`check`] a pipeline that runs only once the names in `bound` are bound:
/// a condition may read them although `env` does not hold them yet.
pub fn check_with_bindings(
    pipeline: &Pipeline,
    env: &Env,
    bound: &FxHashSet<String>,
) -> Result<(), Diagnostic> {
    walk(pipeline, env, bound).map(|_| ())
}

/// The fields of the records `pipeline` sends on, when its producer declares
/// them: what a display needs to write each field the way its kind asks.
/// `None` when the first stage names no builtin whose fields are known, as a
/// reader of standard input or a call the shadowed utility answers do.
pub fn producer_fields(
    pipeline: &Pipeline,
    env: &Env,
) -> Option<&'static [crate::contracts::Field]> {
    match pipeline.stages.first()? {
        PipelineStage::CommandCall { name, args, .. } => {
            let words = literal_words(args, env)?;
            env.emitted_fields(name, &words)
        }
        _ => None,
    }
}

/// The record fields after every stage, `None` once they are unknown.
fn walk(
    pipeline: &Pipeline,
    env: &Env,
    bound: &FxHashSet<String>,
) -> Result<Option<Vec<String>>, Diagnostic> {
    let mut fields: Option<Vec<String>> = None;
    let mut producer = true;
    for stage in &pipeline.stages {
        match stage {
            PipelineStage::Read { .. }
            | PipelineStage::Heredoc { .. }
            | PipelineStage::HereString { .. } => continue,
            PipelineStage::Write { .. } | PipelineStage::FdRedirect { .. } => fields = None,
            PipelineStage::CommandCall { name, args, .. } => {
                fields = if producer {
                    literal_words(args, env)
                        .and_then(|words| env.emitted_fields(name, &words))
                        .map(|fields| fields.iter().map(|field| field.name.to_string()).collect())
                } else {
                    None
                };
            }
            PipelineStage::Filter { condition } => {
                if let Some(fields) = &fields {
                    check_filter(condition, fields, env, bound)?;
                }
            }
            PipelineStage::Map { projections } => {
                if let Some(fields) = &fields {
                    for projection in projections {
                        check_projection(projection, fields)?;
                    }
                }
                fields = Some(
                    projections
                        .iter()
                        .enumerate()
                        .map(|(index, projection)| projection_column(projection, index))
                        .collect(),
                );
            }
            PipelineStage::Sort { column, span, .. } => {
                if let Some(fields) = &fields
                    && !fields.contains(column)
                {
                    return Err(unknown_field(column, fields, Some(span.clone()), false));
                }
            }
            PipelineStage::Mark { .. } | PipelineStage::Limit { .. } => {}
            PipelineStage::Count
            | PipelineStage::BoundaryOperator { .. }
            | PipelineStage::Traverse { .. } => fields = None,
        }
        producer = false;
    }
    Ok(fields)
}

/// The producer's words, when reading them cannot run anything: literals and
/// bound variables. Anything else leaves the producer's shape unknown.
pub(crate) fn literal_words(args: &[Expr], env: &Env) -> Option<Vec<Val>> {
    args.iter()
        .map(|arg| match arg.unpack() {
            Expr::Ident(word) => Some(Val::String(word.clone())),
            Expr::String(parts) => StringPart::literal_text(parts).map(Val::String),
            Expr::Int(n) => Some(Val::Int(*n)),
            Expr::Float(f) => Some(Val::Float(*f)),
            Expr::Bool(b) => Some(Val::Bool(*b)),
            Expr::Variable(name) => env
                .local_vars
                .as_ref()
                .and_then(|locals| locals.get(name))
                .or_else(|| env.vars.read().get(name).cloned()),
            _ => None,
        })
        .collect()
}

/// A `filter` keeps a record only when every name its condition reads is a
/// field of the record or bound outside it, so a name that is neither drops
/// every record.
fn check_filter(
    condition: &Expr,
    fields: &[String],
    env: &Env,
    bound: &FxHashSet<String>,
) -> Result<(), Diagnostic> {
    let mut names: Vec<String> = referenced_idents(condition).into_iter().collect();
    names.sort();
    match names.into_iter().find(|name| {
        !fields.contains(name) && !binds_outside_record(env, name) && !bound.contains(name)
    }) {
        Some(name) => Err(unknown_field(
            &name,
            fields,
            name_span(condition, &name),
            true,
        )),
        None => Ok(()),
    }
}

/// A projection that names a field, alone or at the root of a dotted path,
/// reads it from the record. A computed projection reads its names as a
/// value does, so it is not a field reference.
fn check_projection(projection: &Expr, fields: &[String]) -> Result<(), Diagnostic> {
    let mut root = projection;
    while let Expr::MemberAccess { expr, .. } = root.unpack() {
        root = expr;
    }
    match root.unpack() {
        Expr::Ident(name) if !fields.contains(name) => {
            Err(unknown_field(name, fields, spanned_at(root), false))
        }
        _ => Ok(()),
    }
}

fn spanned_at(expr: &Expr) -> Option<fshell_core::span::Span> {
    match expr {
        Expr::Spanned { span, .. } => Some(span.clone()),
        _ => None,
    }
}

/// Where the bare name `name` is first written in `expr`.
fn name_span(expr: &Expr, name: &str) -> Option<fshell_core::span::Span> {
    match expr {
        Expr::Spanned { expr: inner, span } => match inner.as_ref() {
            Expr::Ident(ident) if ident == name => Some(span.clone()),
            inner => name_span(inner, name),
        },
        Expr::BinaryOp { lhs, rhs, .. } => name_span(lhs, name).or_else(|| name_span(rhs, name)),
        Expr::Not(inner) | Expr::Neg(inner) | Expr::ArithmeticExpansion(inner) => {
            name_span(inner, name)
        }
        Expr::MemberAccess { expr, .. } => name_span(expr, name),
        Expr::List(items) => items.iter().find_map(|item| name_span(item, name)),
        Expr::Map(entries) => entries.iter().find_map(|(_, value)| name_span(value, name)),
        Expr::String(parts) => parts.iter().find_map(|part| match part {
            StringPart::Expr { expr, .. } => name_span(expr, name),
            StringPart::Lit { .. } => None,
        }),
        _ => None,
    }
}

fn unknown_field(
    name: &str,
    fields: &[String],
    span: Option<fshell_core::span::Span>,
    in_filter: bool,
) -> Diagnostic {
    let suggestion = crate::suggestions::closest(name, fields.iter().map(String::as_str));
    let help = match &suggestion {
        Some(_) => String::new(),
        None if in_filter => format!("to compare with the text itself, quote it: `\"{name}\"`"),
        None => String::new(),
    };
    let listed: Vec<String> = fields.iter().map(|field| format!("`{field}`")).collect();
    let mut diagnostic: Diagnostic = EngineError::UnknownField {
        field: name.to_string(),
        help,
        span: span.clone(),
    }
    .into();
    diagnostic = diagnostic.with_note(format!("the records carry {}", listed.join(", ")));
    // The field name is exactly what the span covers, so replacing it with the
    // suggested field is an edit the line editor can apply without guessing.
    if let Some(field) = &suggestion
        && let Some(span) = &span
        && let Some(source) = span.source()
    {
        let range = SpanRange::new(span.offset(), span.len());
        if source.slice(range) == Some(name) {
            return diagnostic.with_fix(Fix::new(
                format!("did you mean `{field}`?"),
                Applicability::MachineApplicable,
                vec![Edit {
                    source: Arc::clone(source),
                    range,
                    replacement: field.clone(),
                }],
            ));
        }
    }
    match suggestion {
        Some(field) => diagnostic.with_suggestion(format!("`{field}`")),
        None => diagnostic,
    }
}
