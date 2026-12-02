// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Built-in `chart` command: render ASCII/ANSI bar charts, histograms, and summary tables from pipeline data.

use crate::error::BuiltinError;
use fshell_core::span::Span;
use fshell_core::theme::{Theme, ThemeColor};
use fshell_core::{Diagnostic, Val};
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use unicode_width::UnicodeWidthStr;
use ustr::ustr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChartType {
    Bar,
    Table,
    Histogram,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
}

const TYPES: &[Choice] = &[
    Choice {
        value: "bar",
        aliases: &[],
        description: "One bar per group",
    },
    Choice {
        value: "table",
        aliases: &[],
        description: "A table of the groups and their values",
    },
    Choice {
        value: "histogram",
        aliases: &["hist"],
        description: "The distribution of the values",
    },
];

const ORDERS: &[Choice] = &[
    Choice {
        value: "desc",
        aliases: &[],
        description: "Largest first",
    },
    Choice {
        value: "asc",
        aliases: &[],
        description: "Smallest first",
    },
];

pub static CHART: CommandSpec = CommandSpec {
    name: "chart",
    aliases: &[],
    summary: "Chart records grouped by a field",
    description: "Groups the records it is given, from the input or as a list operand, by the \
        field `--by` names, and draws one bar per group: the sum of the `--val` field, or with \
        `--count` how many records the group has. `--type` draws a table or a histogram \
        instead.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag {
                id: "by",
                short: None,
                long: Some("by"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FIELD",
                    kind: ValueKind::Text,
                }),
                description: "The field to group by",
            },
            Flag {
                id: "val",
                short: None,
                long: Some("val"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FIELD",
                    kind: ValueKind::Text,
                }),
                description: "The field whose values each group sums",
            },
            Flag::switch("count", None, Some("count"), "Count each group's records"),
            Flag {
                id: "type",
                short: None,
                long: Some("type"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "TYPE",
                    kind: ValueKind::Choice(TYPES),
                }),
                description: "What to draw; bar unless given",
            },
            Flag {
                id: "sort",
                short: None,
                long: Some("sort"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "ORDER",
                    kind: ValueKind::Choice(ORDERS),
                }),
                description: "The order of the groups; desc unless given",
            },
            Flag {
                id: "limit",
                short: Some('n'),
                long: Some("limit"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Count,
                }),
                description: "Only the first N groups",
            },
        ],
        positionals: &[Positional {
            name: "RECORDS",
            kind: ValueKind::Any,
            description: "A list of records, instead of the input",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "ps | chart --by user --val cpu -n 5",
            explanation: "The five users using the most CPU.",
        },
        Example {
            input: "ls | chart --by type --count",
            explanation: "How many entries of each type.",
        },
    ],
    related: &["count", "sort"],
    contract: Contract::NONE,
};

pub fn chart_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let Some(by) = args.text("by").map(str::to_string) else {
        return Err(BuiltinError::MissingArgument {
            cmd: "chart".into(),
            description: "--by <field> is required".into(),
            span,
        }
        .into());
    };
    let direct_list = match args.operand("RECORDS") {
        None => None,
        Some(Val::List(items)) => Some(items.clone()),
        Some(other) => {
            return Err(BuiltinError::UnexpectedArgument {
                cmd: "chart".into(),
                arg: other.to_text(),
                span,
            }
            .into());
        }
    };
    let val_field = args.text("val").map(str::to_string);
    let count_mode = args.flag("count");
    let chart_type = match args.text("type") {
        Some("table") => ChartType::Table,
        Some("histogram") => ChartType::Histogram,
        _ => ChartType::Bar,
    };
    let sort_order = match args.text("sort") {
        Some("asc") => SortOrder::Asc,
        _ => SortOrder::Desc,
    };
    let limit = args
        .int("limit")
        .map(|n| usize::try_from(n).unwrap_or(usize::MAX));

    let env_clone = env.clone();
    let theme = env.active_theme();
    // Captured or rerouted output is data a consumer reads, whatever the
    // colour setting: only a stage writing directly consults the decision.
    let color = env.writes_directly()
        && fshell_render::color_enabled(
            env.options.read().error_color,
            fshell_engine::is_stdout_a_tty(),
        );

    tokio::spawn(async move {
        let mut items = Vec::new();

        if let Some(list) = direct_list {
            for item in list {
                items.push(Arc::new(item));
            }
        } else if let Some(mut rx) = in_rx {
            while let Some(payload) = rx.recv().await {
                if env_clone.job_control.cancellation.load(Ordering::Relaxed) {
                    return;
                }
                match payload {
                    PipelinePayload::Data(val_arc) => {
                        items.push(val_arc);
                    }
                    PipelinePayload::Control(data) => {
                        let _ = tx.send(PipelinePayload::Control(data)).await;
                    }
                    PipelinePayload::Bytes(_) => {}
                }
            }
        }

        if items.is_empty() {
            let _ = tx
                .send(PipelinePayload::Data(Arc::new(Val::String(
                    "(no data)\n".to_string(),
                ))))
                .await;
            return;
        }

        let term_width = fshell_terminal::size()
            .map(|(w, _)| w as usize)
            .unwrap_or(80);

        let rendered = render_chart_data(
            &items,
            &by,
            val_field.as_deref(),
            count_mode,
            chart_type,
            sort_order,
            limit,
            term_width,
            &theme,
            color,
        );

        let _ = tx
            .send(PipelinePayload::Data(Arc::new(Val::String(rendered))))
            .await;
    });

    Ok(())
}

fn nu_color(c: &ThemeColor) -> nu_ansi_term::Color {
    let (r, g, b) = c.to_rgb();
    nu_ansi_term::Color::Rgb(r, g, b)
}

#[derive(Debug, Clone)]
struct DataGroup {
    label: String,
    value: f64,
    count: usize,
}

/// `text` in `style` where the output carries colour, and as written otherwise.
fn paint(style: impl Into<nu_ansi_term::Style>, text: &str, color: bool) -> String {
    if color {
        style.into().paint(text).to_string()
    } else {
        text.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn render_chart_data(
    items: &[Arc<Val>],
    by_field: &str,
    val_field: Option<&str>,
    count_mode: bool,
    chart_type: ChartType,
    sort_order: SortOrder,
    limit: Option<usize>,
    term_width: usize,
    theme: &Theme,
    color: bool,
) -> String {
    if chart_type == ChartType::Histogram {
        return render_histogram(items, by_field, val_field, term_width, theme, color);
    }

    // Aggregate by categorical group
    let mut groups_map: indexmap::IndexMap<String, (f64, usize)> = indexmap::IndexMap::new();
    let by_key = ustr(by_field);
    let val_key = val_field.map(ustr);

    for item in items {
        if let Val::Map(map) = item.as_ref() {
            let label = map
                .get(&by_key)
                .map(|v| v.to_text())
                .unwrap_or_else(|| "(null)".to_string());

            let val = if count_mode || val_key.is_none() {
                1.0
            } else if let Some(vk) = val_key {
                match map.get(&vk) {
                    Some(Val::Int(i)) => *i as f64,
                    Some(Val::Float(f)) => *f,
                    _ => 0.0,
                }
            } else {
                1.0
            };

            let entry = groups_map.entry(label).or_insert((0.0, 0));
            entry.0 += val;
            entry.1 += 1;
        }
    }

    if groups_map.is_empty() {
        return "(no data matching group field)\n".to_string();
    }

    let mut groups: Vec<DataGroup> = groups_map
        .into_iter()
        .map(|(label, (value, count))| DataGroup {
            label,
            value,
            count,
        })
        .collect();

    // Sort groups
    groups.sort_by(|a, b| {
        let ord = a
            .value
            .partial_cmp(&b.value)
            .unwrap_or(std::cmp::Ordering::Equal);
        if sort_order == SortOrder::Desc {
            ord.reverse()
        } else {
            ord
        }
    });

    let total_value: f64 = groups.iter().map(|g| g.value).sum();

    // Limit groups if requested
    let display_groups = if let Some(n) = limit {
        if n < groups.len() {
            let mut top: Vec<DataGroup> = groups[..n].to_vec();
            let other_val: f64 = groups[n..].iter().map(|g| g.value).sum();
            let other_cnt: usize = groups[n..].iter().map(|g| g.count).sum();
            if other_cnt > 0 {
                top.push(DataGroup {
                    label: "(other)".to_string(),
                    value: other_val,
                    count: other_cnt,
                });
            }
            top
        } else {
            groups
        }
    } else {
        groups
    };

    match chart_type {
        ChartType::Bar => render_bar_groups(&display_groups, total_value, term_width, theme, color),
        ChartType::Table => render_table_groups(
            &display_groups,
            total_value,
            val_field.is_some(),
            theme,
            color,
        ),
        ChartType::Histogram => unreachable!(),
    }
}

fn format_metric_value(val: f64) -> String {
    let abs_val = val.abs();
    if abs_val >= 1_000_000_000.0 {
        format!("{:.1}G", val / 1_000_000_000.0)
    } else if abs_val >= 1_000_000.0 {
        format!("{:.1}M", val / 1_000_000.0)
    } else if abs_val >= 1_000.0 {
        format!("{:.1}K", val / 1_000.0)
    } else if (val.fract() - 0.0).abs() < 1e-4 {
        format!("{:.0}", val)
    } else {
        format!("{:.2}", val)
    }
}

fn render_bar_groups(
    groups: &[DataGroup],
    total_value: f64,
    term_width: usize,
    theme: &Theme,
    color: bool,
) -> String {
    if groups.is_empty() {
        return "(no data)\n".to_string();
    }

    let max_val = groups.iter().map(|g| g.value).fold(0.0_f64, f64::max);
    let max_label_len = groups
        .iter()
        .map(|g| g.label.width())
        .max()
        .unwrap_or(4)
        .min(term_width / 3)
        .max(4);

    let max_val_len = groups
        .iter()
        .map(|g| format_metric_value(g.value).len())
        .max()
        .unwrap_or(4)
        .max(4);

    let label_style = nu_color(&theme.syntax.keyword).bold();
    let bar_style = nu_color(&theme.status.ok);
    let val_style = nu_color(&theme.widgets.foreground);
    let pct_style = nu_color(&theme.status.muted);

    // Reserved: label + 2 spaces + bar + 2 spaces + value (max_val_len) + 2 spaces + percentage "(100%)" (6 chars)
    let non_bar_width = max_label_len + 2 + 2 + max_val_len + 2 + 6;
    let bar_area_width = term_width.saturating_sub(non_bar_width).clamp(10, 80);

    const FRACTIONAL_BLOCKS: &[char] = &[' ', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

    let mut out = String::new();
    for g in groups {
        // Truncate or pad label
        let label_w = g.label.width();
        let display_label = if label_w > max_label_len {
            let mut s = String::new();
            let mut w = 0;
            for c in g.label.chars() {
                let cw = unicode_width::UnicodeWidthChar::width(c).unwrap_or(1);
                if w + cw + 1 > max_label_len {
                    break;
                }
                s.push(c);
                w += cw;
            }
            s.push('…');
            let pad = max_label_len.saturating_sub(s.width());
            format!("{}{}", s, " ".repeat(pad))
        } else {
            format!("{}{}", g.label, " ".repeat(max_label_len - label_w))
        };

        let ratio = if max_val > 0.0 {
            (g.value / max_val).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let exact_blocks = ratio * (bar_area_width as f64);
        let full_blocks = exact_blocks.floor() as usize;
        let remainder = exact_blocks - (full_blocks as f64);
        let frac_idx = (remainder * 8.0).round() as usize;

        let mut bar = "█".repeat(full_blocks);
        if full_blocks < bar_area_width && frac_idx > 0 && frac_idx < FRACTIONAL_BLOCKS.len() {
            bar.push(FRACTIONAL_BLOCKS[frac_idx]);
        }
        let bar_pad = bar_area_width.saturating_sub(bar.width());
        let bar_padded = format!("{}{}", bar, " ".repeat(bar_pad));

        let formatted_val = format_metric_value(g.value);
        let val_pad = max_val_len.saturating_sub(formatted_val.len());
        let val_aligned = format!("{}{}", " ".repeat(val_pad), formatted_val);

        let pct = if total_value > 0.0 {
            (g.value / total_value * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        out.push_str(&format!(
            "{}  {}  {}  {}\n",
            paint(label_style, &display_label, color),
            paint(bar_style, &bar_padded, color),
            paint(val_style, &val_aligned, color),
            paint(pct_style, &format!("{:>4.0}%", pct), color)
        ));
    }

    out
}

fn render_table_groups(
    groups: &[DataGroup],
    total_value: f64,
    has_custom_val: bool,
    theme: &Theme,
    color: bool,
) -> String {
    let header_style = nu_color(&theme.widgets.title).bold().underline();
    let border_style = nu_color(&theme.status.muted);
    let val_style = nu_color(&theme.widgets.foreground);
    let bar_style = nu_color(&theme.status.ok);

    let val_header = if has_custom_val { "VALUE" } else { "COUNT" };
    let mut out = String::new();

    let max_label_len = groups
        .iter()
        .map(|g| g.label.width())
        .max()
        .unwrap_or(8)
        .max(8);

    // Padding precedes painting: an SGR-wrapped cell is wider than its text,
    // and that width must not decide the column.
    out.push_str(&format!(
        "{}   {}   {}   {}\n",
        paint(
            header_style,
            &format!("{:<width$}", "CATEGORY", width = max_label_len),
            color
        ),
        paint(header_style, &format!("{:>10}", val_header), color),
        paint(header_style, &format!("{:>8}", "PERCENT"), color),
        paint(header_style, "DISTRIBUTION", color)
    ));

    out.push_str(&paint(border_style, &"─".repeat(max_label_len + 45), color));
    out.push('\n');

    let max_val = groups.iter().map(|g| g.value).fold(0.0_f64, f64::max);

    for g in groups {
        let label_pad = max_label_len.saturating_sub(g.label.width());
        let padded_label = format!("{}{}", g.label, " ".repeat(label_pad));

        let formatted_val = format_metric_value(g.value);
        let pct = if total_value > 0.0 {
            g.value / total_value * 100.0
        } else {
            0.0
        };

        let ratio = if max_val > 0.0 {
            g.value / max_val
        } else {
            0.0
        };
        let bar_len = (ratio * 16.0).round() as usize;
        let bar_str = "█".repeat(bar_len);

        out.push_str(&format!(
            "{:<lbl$}   {}   {:>7.1}%   {}\n",
            padded_label,
            paint(val_style, &format!("{formatted_val:>10}"), color),
            pct,
            paint(bar_style, &bar_str, color),
            lbl = max_label_len
        ));
    }

    out
}

fn render_histogram(
    items: &[Arc<Val>],
    by_field: &str,
    val_field: Option<&str>,
    term_width: usize,
    theme: &Theme,
    color: bool,
) -> String {
    let key = ustr(val_field.unwrap_or(by_field));
    let mut numbers: Vec<f64> = Vec::new();

    for item in items {
        if let Val::Map(map) = item.as_ref() {
            match map.get(&key) {
                Some(Val::Int(i)) => numbers.push(*i as f64),
                Some(Val::Float(f)) => numbers.push(*f),
                _ => {}
            }
        }
    }

    if numbers.is_empty() {
        return "(no numeric data found for histogram)\n".to_string();
    }

    let min = numbers.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = numbers.iter().cloned().fold(f64::NEG_INFINITY, f64::max);

    let bin_count = 8.min(numbers.len().max(1));
    let range = max - min;

    let mut bins = vec![0usize; bin_count];
    let bin_width = if range > 0.0 {
        range / (bin_count as f64)
    } else {
        1.0
    };

    for n in &numbers {
        let idx = if range > 0.0 {
            ((*n - min) / bin_width).floor() as usize
        } else {
            0
        };
        let clamped_idx = idx.min(bin_count - 1);
        bins[clamped_idx] += 1;
    }

    let total_samples = numbers.len() as f64;
    let max_bin_count = bins.iter().cloned().max().unwrap_or(1);

    let label_style = nu_color(&theme.syntax.type_name).bold();
    let bar_style = nu_color(&theme.status.ok);
    let val_style = nu_color(&theme.widgets.foreground);
    let pct_style = nu_color(&theme.status.muted);

    let bar_width = term_width.saturating_sub(40).clamp(10, 50);

    let mut out = String::new();
    out.push_str(&format!(
        "Histogram of {} ({} samples, min: {}, max: {}):\n\n",
        key.as_str(),
        numbers.len(),
        format_metric_value(min),
        format_metric_value(max)
    ));

    for (i, count) in bins.iter().enumerate() {
        let bin_start = min + (i as f64) * bin_width;
        let bin_end = if i + 1 == bin_count {
            max
        } else {
            min + ((i + 1) as f64) * bin_width
        };

        let range_label = format!(
            "[{:>6} - {:>6})",
            format_metric_value(bin_start),
            format_metric_value(bin_end)
        );
        let ratio = if max_bin_count > 0 {
            (*count as f64) / (max_bin_count as f64)
        } else {
            0.0
        };

        let bar_len = (ratio * (bar_width as f64)).round() as usize;
        let bar_str = "█".repeat(bar_len);
        let bar_padded = format!(
            "{}{}",
            bar_str,
            " ".repeat(bar_width.saturating_sub(bar_len))
        );

        let pct = if total_samples > 0.0 {
            (*count as f64) / total_samples * 100.0
        } else {
            0.0
        };

        out.push_str(&format!(
            "{}  {}  {}  {}\n",
            paint(label_style, &range_label, color),
            paint(bar_style, &bar_padded, color),
            paint(val_style, &format!("{:>5}", count), color),
            paint(pct_style, &format!("{:>4.0}%", pct), color)
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fshell_core::FxIndexMap;

    fn make_test_record(user: &str, cpu: f64) -> Val {
        let mut m = FxIndexMap::default();
        m.insert(ustr("user"), Val::String(user.to_string()));
        m.insert(ustr("cpu"), Val::Float(cpu));
        Val::Map(m)
    }

    #[test]
    fn test_chart_bar_aggregation() {
        let theme = Theme::default_theme();
        let items = vec![
            Arc::new(make_test_record("alice", 20.0)),
            Arc::new(make_test_record("bob", 50.0)),
            Arc::new(make_test_record("alice", 30.0)),
        ];

        let out = render_chart_data(
            &items,
            "user",
            Some("cpu"),
            false,
            ChartType::Bar,
            SortOrder::Desc,
            None,
            80,
            &theme,
            false,
        );

        assert!(out.contains("bob"));
        assert!(out.contains("alice"));
        assert!(out.contains("50"));
    }

    #[test]
    fn test_chart_count_aggregation() {
        let theme = Theme::default_theme();
        let items = vec![
            Arc::new(make_test_record("alice", 1.0)),
            Arc::new(make_test_record("alice", 2.0)),
            Arc::new(make_test_record("bob", 1.0)),
        ];

        let out = render_chart_data(
            &items,
            "user",
            None,
            true,
            ChartType::Bar,
            SortOrder::Desc,
            None,
            80,
            &theme,
            false,
        );

        assert!(out.contains("alice"));
        assert!(out.contains("bob"));
        assert!(out.contains("67%"));
    }

    #[test]
    fn test_chart_histogram() {
        let theme = Theme::default_theme();
        let items = vec![
            Arc::new(make_test_record("a", 5.0)),
            Arc::new(make_test_record("b", 15.0)),
            Arc::new(make_test_record("c", 25.0)),
        ];

        let out = render_chart_data(
            &items,
            "cpu",
            None,
            false,
            ChartType::Histogram,
            SortOrder::Desc,
            None,
            80,
            &theme,
            false,
        );

        assert!(out.contains("Histogram"));
        assert!(out.contains("min:"));
    }

    #[test]
    fn colour_is_written_only_where_the_renderer_is_told_to() {
        let theme = Theme::default_theme();
        let items = vec![
            Arc::new(make_test_record("alice", 20.0)),
            Arc::new(make_test_record("bob", 50.0)),
        ];
        for chart_type in [ChartType::Bar, ChartType::Table, ChartType::Histogram] {
            let render = |color| {
                render_chart_data(
                    &items,
                    "user",
                    Some("cpu"),
                    false,
                    chart_type,
                    SortOrder::Desc,
                    None,
                    80,
                    &theme,
                    color,
                )
            };
            let plain = render(false);
            let coloured = render(true);
            assert!(!plain.contains('\x1b'), "{chart_type:?}: {plain:?}");
            assert!(coloured.contains('\x1b'), "{chart_type:?}: {coloured:?}");
            assert_eq!(
                fshell_terminal::ansi::strip(&coloured),
                plain,
                "{chart_type:?}"
            );
        }
    }
}
