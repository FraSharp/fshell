// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! One JSON object on one line: the record, plus the deterministic text of the
//! same diagnostic.

use crate::context::RenderContext;
use fshell_core::diagnostic::{Diagnostic, PolicyLookup};

pub(crate) fn render(diag: &Diagnostic, policy: &dyn PolicyLookup) -> String {
    let rendered = crate::human::render(
        diag,
        diag.classify(policy).severity,
        RenderContext::deterministic(),
        policy,
    );
    let mut record = diag.record_json(policy);
    if let Some(object) = record.as_object_mut() {
        object.insert(
            "rendered".into(),
            serde_json::Value::String(rendered.trim_end_matches('\n').to_string()),
        );
    }
    record.to_string()
}
