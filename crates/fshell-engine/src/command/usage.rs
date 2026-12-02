// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The plain-text forms of a specification shared by error messages, help
//! and the reference documentation.

use super::{CommandSpec, Flag, FlagValue, Positional, Value, ValueKind};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// The width help is laid out at when nothing reports a terminal's.
pub const DEFAULT_HELP_WIDTH: usize = 80;

/// Where a wrapped summary continues.
const SUMMARY_INDENT: usize = 2;
/// Where a wrapped synopsis continues.
const USAGE_INDENT: usize = "Usage: ".len();
/// Where a command line and its explanation continue.
const INPUT_INDENT: usize = 4;
const EXPLANATION_INDENT: usize = 4;
/// The two spaces before a two-column row and the gap before its description.
const ROW_INDENT: usize = 2;
const ROW_GAP: usize = 2;

impl CommandSpec {
    /// One line of usage: `head [OPTION]... [FILE]...`.
    pub fn synopsis(&self) -> String {
        self.synopsis_as(self.name)
    }

    /// The whole of a command's help at the width of a plain document.
    pub fn help_text(&self) -> String {
        self.help_text_at(DEFAULT_HELP_WIDTH)
    }

    /// The whole of a command's help at the width it is about to be printed
    /// at: the terminal's when standard output is one, a plain document's
    /// otherwise.
    pub fn help_text_for_stdout(&self) -> String {
        if crate::is_stdout_a_tty() {
            self.help_text_at(crate::presentation::stdout_size().0)
        } else {
            self.help_text()
        }
    }

    /// The whole of a command's help, wrapped at `width` columns: what it
    /// does, how it is used, its examples, its description, its arguments
    /// and its subcommands.
    pub fn help_text_at(&self, width: usize) -> String {
        let mut text = String::new();
        push_wrapped(
            &mut text,
            "",
            &format!("{} - {}", self.name, self.summary),
            SUMMARY_INDENT,
            width,
        );
        text.push('\n');
        push_wrapped(&mut text, "Usage: ", &self.synopsis(), USAGE_INDENT, width);
        if !self.examples.is_empty() {
            text.push('\n');
            text.push_str("Examples:\n");
            for example in self.examples {
                push_wrapped(&mut text, "  ", example.input, INPUT_INDENT, width);
                push_wrapped(
                    &mut text,
                    "    ",
                    example.explanation,
                    EXPLANATION_INDENT,
                    width,
                );
            }
        }
        if !self.description.is_empty() {
            text.push('\n');
            push_wrapped(&mut text, "", self.description.trim_end(), 0, width);
        }
        let options: Vec<(String, String)> = self
            .signature
            .flags
            .iter()
            .map(|flag| (flag.forms(), described(flag.description, flag_value(flag))))
            .chain(
                self.signature
                    .positionals
                    .iter()
                    .chain(&self.signature.rest)
                    .filter(|p| !p.description.is_empty())
                    .map(|p| (p.name.to_string(), described(p.description, Some(&p.kind)))),
            )
            .collect();
        section(&mut text, "Arguments", &options, width);
        let commands: Vec<(String, String)> = self
            .signature
            .subcommands
            .iter()
            .map(|sub| {
                (
                    sub.names().collect::<Vec<_>>().join(", "),
                    sub.summary.to_string(),
                )
            })
            .collect();
        section(&mut text, "Commands", &commands, width);
        text
    }

    pub(super) fn synopsis_as(&self, command: &str) -> String {
        let signature = &self.signature;
        let mut line = command.to_string();
        if !signature.flags.is_empty() {
            line.push_str(" [OPTION]...");
        }
        if !signature.subcommands.is_empty() {
            let optional = signature.subcommand_optional
                || !signature.positionals.is_empty()
                || signature.rest.is_some();
            line.push_str(if optional { " [COMMAND]" } else { " COMMAND" });
        }
        for positional in signature.positionals {
            line.push(' ');
            line.push_str(&operand(positional, ""));
        }
        if let Some(rest) = &signature.rest {
            line.push(' ');
            line.push_str(&operand(rest, "..."));
        }
        line
    }
}

fn operand(positional: &Positional, repeat: &str) -> String {
    if positional.required {
        format!("{}{repeat}", positional.name)
    } else {
        format!("[{}]{repeat}", positional.name)
    }
}

impl Flag {
    /// Every spelling with its value: `-k, --key FIELD`, `--color[=WHEN]`.
    pub fn forms(&self) -> String {
        let (separate, attached) = match &self.value {
            FlagValue::Switch | FlagValue::Set(_) => (String::new(), String::new()),
            FlagValue::Required(value) => (format!(" {}", value.name), format!(" {}", value.name)),
            FlagValue::Optional { value, .. } => (String::new(), format!("[={}]", value.name)),
        };
        let mut forms: Vec<String> = Vec::new();
        if let Some(short) = self.short {
            forms.push(format!("-{short}{separate}"));
        }
        for long in self.long.iter().chain(self.aliases) {
            forms.push(format!("--{long}{attached}"));
        }
        forms.join(", ")
    }
}

pub(super) fn flag_value(flag: &Flag) -> Option<&ValueKind> {
    match &flag.value {
        FlagValue::Required(Value { kind, .. })
        | FlagValue::Optional {
            value: Value { kind, .. },
            ..
        } => Some(kind),
        FlagValue::Switch | FlagValue::Set(_) => None,
    }
}

/// A description followed by the words a choice accepts.
pub(super) fn described(description: &str, kind: Option<&ValueKind>) -> String {
    match kind {
        Some(ValueKind::Choice(choices)) => {
            let words: Vec<&str> = choices.iter().map(|c| c.value).collect();
            format!("{description} ({})", words.join(", "))
        }
        _ => description.to_string(),
    }
}

/// A titled two-column list, aligned on the widest entry that keeps its
/// description beside it.
fn section(text: &mut String, title: &str, rows: &[(String, String)], width: usize) {
    if rows.is_empty() {
        return;
    }
    let column = rows
        .iter()
        .filter(|(left, _)| !stacks(left, width))
        .map(|(left, _)| display_width(left))
        .max()
        .unwrap_or(0);
    let description_indent = ROW_INDENT + column + ROW_GAP;
    text.push_str(&format!("\n{title}:\n"));
    for (left, right) in rows {
        if stacks(left, width) {
            push_wrapped(text, "  ", left, ROW_INDENT + ROW_GAP, width);
            if !right.is_empty() {
                push_wrapped(text, "    ", right, ROW_INDENT + ROW_GAP, width);
            }
        } else {
            let padding = " ".repeat(column - display_width(left));
            let first = format!("  {left}{padding}  ");
            push_wrapped(text, &first, right, description_indent, width);
        }
    }
}

/// Whether a form leaves its description less than half the width, where it
/// would wrap into a sliver and belongs on the following line instead.
fn stacks(form: &str, width: usize) -> bool {
    2 * (display_width(form) + ROW_INDENT + ROW_GAP) > width
}

/// `text` laid out in lines no wider than `width` columns, the first starting
/// with `first` and each later one with `indent` spaces. A word is broken only
/// when it is wider than the line it would start.
pub fn wrap_lines(first: &str, text: &str, indent: usize, width: usize) -> Vec<String> {
    let width = width.max(1);
    let hanging = " ".repeat(indent);
    let mut lines: Vec<String> = Vec::new();
    let mut line = first.to_string();
    let mut used = display_width(first);
    let mut empty = true;
    for (index, logical) in text.split('\n').enumerate() {
        if index > 0 {
            lines.push(line.trim_end().to_string());
            line = hanging.clone();
            used = indent;
            empty = true;
        }
        for word in logical.split_whitespace() {
            let width_of = display_width(word);
            let gap = usize::from(!empty);
            if !empty && used + gap + width_of > width {
                lines.push(line.trim_end().to_string());
                line = hanging.clone();
                used = indent;
                empty = true;
            }
            if used + usize::from(!empty) + width_of <= width {
                if !empty {
                    line.push(' ');
                    used += 1;
                }
                line.push_str(word);
                used += width_of;
                empty = false;
            } else {
                if !empty {
                    line.push(' ');
                    used += 1;
                }
                for character in word.chars() {
                    let character_width = UnicodeWidthChar::width(character).unwrap_or(0);
                    if used + character_width > width {
                        lines.push(line.trim_end().to_string());
                        line = hanging.clone();
                        used = indent;
                    }
                    line.push(character);
                    used += character_width;
                }
                empty = false;
            }
        }
    }
    lines.push(line.trim_end().to_string());
    lines
}

/// [`wrap_lines`] appended to `out`, each line ended with a newline.
fn push_wrapped(out: &mut String, first: &str, text: &str, indent: usize, width: usize) {
    for line in wrap_lines(first, text, indent, width) {
        out.push_str(&line);
        out.push('\n');
    }
}

fn display_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}
