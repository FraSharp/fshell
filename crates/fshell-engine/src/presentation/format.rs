// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Human-readable sizes and timestamps shared by the record and listing views.

use chrono::{Local, Utc};

pub(super) fn format_size_human(size: u64) -> String {
    const UNITS: &[&str] = &["B", "K", "M", "G", "T", "P"];
    let mut s = size as f64;
    let mut unit_idx = 0;
    while s >= 1024.0 && unit_idx < UNITS.len() - 1 {
        s /= 1024.0;
        unit_idx += 1;
    }
    if unit_idx == 0 {
        format!("{}{}", s as u64, UNITS[unit_idx])
    } else {
        format!("{:.1}{}", s, UNITS[unit_idx])
    }
}

pub(super) fn format_datetime_ls_style(dt: &chrono::DateTime<Utc>) -> String {
    let six_months_secs: i64 = 6 * 30 * 24 * 60 * 60;
    let is_recent = (dt.timestamp() - Utc::now().timestamp()).abs() < six_months_secs;
    let local = dt.with_timezone(&Local);
    if is_recent {
        local.format("%b %e %H:%M").to_string()
    } else {
        format_datetime_date(dt)
    }
}

/// A timestamp as a table cell reads it: how long ago it was, and the date it
/// fell on once that is a month back. A timestamp ahead of `now` has no
/// "ago" to its name, so it shows its date.
pub(super) fn format_datetime_relative(
    dt: &chrono::DateTime<Utc>,
    now: &chrono::DateTime<Utc>,
) -> String {
    const MONTH: i64 = 30 * 24 * 60 * 60;
    let elapsed = now.signed_duration_since(*dt).num_seconds();
    match elapsed {
        ..=-60 => format_datetime_date(dt),
        -59..=59 => "just now".to_string(),
        60..=3_599 => format!("{}m ago", elapsed / 60),
        3_600..=86_399 => format!("{}h ago", elapsed / 3_600),
        86_400..MONTH => format!("{}d ago", elapsed / 86_400),
        MONTH.. => format_datetime_date(dt),
    }
}

/// The date `dt` fell on, in the form the long listing writes a year.
fn format_datetime_date(dt: &chrono::DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%b %e  %Y").to_string()
}
