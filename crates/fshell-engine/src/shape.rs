// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The fields of the records each stage of a pipeline receives, worked out
//! before the pipeline runs.
//!
//! A builtin whose contract declares a schema says which fields its records
//! may carry. Following them through `map`, `hash --per-record` and the
//! stages that pass records on unchanged gives the fields every later stage
//! receives, so a stage naming a field none of them carries is rejected
//! before any stage starts: such a `sort` would order nothing, such a `map`
//! would fill a column with nulls, and such a `filter` would drop every
//! record. Wherever the shape is not known the pipeline is not checked.

use crate::pipeline::{binds_outside_record, projection_column, referenced_idents};
use crate::{EngineError, Env};
use fshell_core::{Expr, Pipeline, PipelineStage, StringPart, Val};
use miette::SourceSpan;

/// The fields of the records leaving `pipeline`, when they are known.
pub fn output_fields(pipeline: &Pipeline, env: &Env) -> Option<Vec<String>> {
    walk(pipeline, env).ok().flatten()
}

/// Reject `pipeline` when one of its stages names a field that none of the
/// records reaching it carries.
pub fn check(pipeline: &Pipeline, env: &Env) -> Result<(), EngineError> {
    walk(pipeline, env).map(|_| ())
}

/// The record fields after every stage, `None` once they are unknown.
fn walk(pipeline: &Pipeline, env: &Env) -> Result<Option<Vec<String>>, EngineError> {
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
                        .map(|names| names.iter().map(|name| (*name).to_string()).collect())
                } else {
                    None
                };
            }
            PipelineStage::Filter { condition } => {
                if let Some(fields) = &fields {
                    check_filter(condition, fields, env)?;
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
                    return Err(unknown_field(column, fields, Some(*span), false));
                }
            }
            PipelineStage::Mark { .. } | PipelineStage::Limit { .. } => {}
            PipelineStage::Hash { per_record, .. } => {
                fields = fields.filter(|_| *per_record).map(|mut fields| {
                    fields.push("_hash".to_string());
                    fields
                });
            }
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
fn literal_words(args: &[Expr], env: &Env) -> Option<Vec<Val>> {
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
fn check_filter(condition: &Expr, fields: &[String], env: &Env) -> Result<(), EngineError> {
    let mut names: Vec<String> = referenced_idents(condition).into_iter().collect();
    names.sort();
    match names
        .into_iter()
        .find(|name| !fields.contains(name) && !binds_outside_record(env, name))
    {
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
fn check_projection(projection: &Expr, fields: &[String]) -> Result<(), EngineError> {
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

fn spanned_at(expr: &Expr) -> Option<SourceSpan> {
    match expr {
        Expr::Spanned { span, .. } => Some(*span),
        _ => None,
    }
}

/// Where the bare name `name` is first written in `expr`.
fn name_span(expr: &Expr, name: &str) -> Option<SourceSpan> {
    match expr {
        Expr::Spanned { expr: inner, span } => match inner.as_ref() {
            Expr::Ident(ident) if ident == name => Some(*span),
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
    span: Option<SourceSpan>,
    in_filter: bool,
) -> EngineError {
    let mut help = String::new();
    if let Some(field) = crate::suggestions::closest(name, fields.iter().map(String::as_str)) {
        help.push_str(&format!("Did you mean `{field}`? "));
    } else if in_filter {
        help.push_str(&format!(
            "To compare with the text itself, quote it: \"{name}\". "
        ));
    }
    help.push_str(&format!("The records carry: {}.", fields.join(", ")));
    EngineError::UnknownField {
        field: name.to_string(),
        help,
        span,
    }
}
