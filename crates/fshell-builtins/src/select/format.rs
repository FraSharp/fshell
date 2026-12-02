// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Display helpers shared by the selection list.

use fshell_core::Val;
use fshell_core::theme::ThemeColor;
use ratatui::style::Color;

/// Format any structured `Val` into a readable, concise display string.
pub fn format_val_for_display(val: &Val) -> String {
    match val {
        Val::String(s) => s.clone(),
        Val::Map(map) => {
            let primary_keys = [
                "name", "title", "command", "path", "id", "pid", "key", "branch",
            ];
            let mut primary = None;
            for pk in primary_keys {
                let u = ustr::ustr(pk);
                if let Some(v) = map.get(&u) {
                    primary = Some((pk, v.to_text()));
                    break;
                }
            }
            if let Some((pk, pv)) = primary {
                let rest: Vec<String> = map
                    .iter()
                    .filter(|(k, _)| k.as_str() != pk)
                    .map(|(k, v)| format!("{}: {}", k, v.to_text()))
                    .collect();
                if rest.is_empty() {
                    pv
                } else {
                    format!("{} ({})", pv, rest.join(", "))
                }
            } else {
                let items: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.to_text()))
                    .collect();
                items.join(", ")
            }
        }
        Val::List(list) => {
            let items: Vec<String> = list.iter().map(Val::to_text).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_text(),
    }
}

pub(super) fn to_ratatui_color(tc: &ThemeColor) -> Color {
    let (r, g, b) = tc.to_rgb();
    Color::Rgb(r, g, b)
}
