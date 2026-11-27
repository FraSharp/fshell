// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::val_type_precedence;
use fshell_core::Val;
use fshell_core::diagnostic::{Code, Diagnostic};
use fshell_core::span::Span;

/// The failure of ordering records by a field: a record that does not carry
/// the field has no place in the order. The message names the field and the
/// record, which identifies the record among those that do carry it.
pub fn missing_field_diagnostic(column: &str, record: &Val, span: Option<Span>) -> Diagnostic {
    // As one line and cut short: a record can be far wider than a report.
    let record = crate::table::truncate(&crate::table::cell_text(&record.to_text()), 60);
    Diagnostic::for_code(
        Code::RecordLacksField,
        format!("sort: the record {record} has no field `{column}`"),
    )
    .with_help("sort by a field every record carries, or filter out the records that lack it")
    .maybe_with_span(span)
}

pub fn cmp_vals(a: &Val, b: &Val) -> std::cmp::Ordering {
    let prec_a = val_type_precedence(a);
    let prec_b = val_type_precedence(b);
    if prec_a != prec_b {
        return prec_a.cmp(&prec_b);
    }
    match (a, b) {
        (Val::Null, Val::Null) => std::cmp::Ordering::Equal,
        (Val::Bool(x), Val::Bool(y)) => x.cmp(y),
        (Val::Int(x), Val::Int(y)) => x.cmp(y),
        (Val::Float(x), Val::Float(y)) => {
            if x.is_nan() && y.is_nan() {
                std::cmp::Ordering::Equal
            } else if x.is_nan() {
                std::cmp::Ordering::Less
            } else if y.is_nan() {
                std::cmp::Ordering::Greater
            } else {
                x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
            }
        }
        (Val::String(x), Val::String(y)) => x.cmp(y),
        (Val::DateTime(x), Val::DateTime(y)) => x.cmp(y),
        (Val::Blob(x), Val::Blob(y)) => x.cmp(y),
        (Val::List(x), Val::List(y)) => x.len().cmp(&y.len()).then_with(|| {
            for (item_a, item_b) in x.iter().zip(y.iter()) {
                let c = cmp_vals(item_a, item_b);
                if c != std::cmp::Ordering::Equal {
                    return c;
                }
            }
            std::cmp::Ordering::Equal
        }),
        (Val::Map(x), Val::Map(y)) => x.len().cmp(&y.len()),
        (Val::Capability(x), Val::Capability(y)) => format!("{:?}", x).cmp(&format!("{:?}", y)),
        _ => std::cmp::Ordering::Equal,
    }
}
