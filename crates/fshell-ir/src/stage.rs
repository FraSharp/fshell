// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::expr::Expr;
use fshell_core::{SerializationFormat, Span};
use serde::{Deserialize, Serialize};

/// A pipeline stage written as a native stage keyword rather than a command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StageOp {
    /// `filter condition`: keep the records the condition holds for.
    Filter { condition: Expr },
    /// `map projection …`: project each record onto the expressions.
    Map { projections: Vec<Expr> },
    /// `sort field`: order records by a field.
    Sort {
        column: String,
        descending: bool,
        /// The column's extent, which the source parser records separately.
        span: Span,
    },
    /// `mark pattern`: annotate records that match the pattern.
    Mark { pattern: Expr },
    /// `count`: the number of records so far.
    Count,
    /// `limit amount`: keep only the first records.
    Limit { amount: Expr },
    /// `boundary format`: serialize the stream boundary in a format.
    Boundary { format: SerializationFormat },
    /// `traverse edge`: follow an edge from each record.
    Traverse { edge_label: Expr },
}
