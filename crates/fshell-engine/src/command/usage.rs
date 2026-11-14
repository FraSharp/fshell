// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The plain-text forms of a specification shared by error messages, help
//! and the reference documentation.

use super::{CommandSpec, Flag, FlagValue, Positional, Value, ValueKind};

impl CommandSpec {
    /// One line of usage: `head [OPTION]... [FILE]...`.
    pub fn synopsis(&self) -> String {
        self.synopsis_as(self.name)
    }

    /// The whole of a command's help as plain text: what it does, its
    /// usage, options, subcommands and examples.
    pub fn help_text(&self) -> String {
        let signature = &self.signature;
        let mut text = format!(
            "{} - {}\n\nUsage: {}\n",
            self.name,
            self.summary,
            self.synopsis()
        );
        if !self.description.is_empty() {
            text.push('\n');
            text.push_str(self.description.trim_end());
            text.push('\n');
        }
        let options: Vec<(String, String)> = signature
            .flags
            .iter()
            .map(|flag| (flag.forms(), described(flag.description, flag_value(flag))))
            .chain(
                signature
                    .positionals
                    .iter()
                    .chain(&signature.rest)
                    .filter(|p| !p.description.is_empty())
                    .map(|p| (p.name.to_string(), described(p.description, Some(&p.kind)))),
            )
            .collect();
        section(&mut text, "Arguments", &options);
        let commands: Vec<(String, String)> = signature
            .subcommands
            .iter()
            .map(|sub| {
                (
                    sub.names().collect::<Vec<_>>().join(", "),
                    sub.summary.to_string(),
                )
            })
            .collect();
        section(&mut text, "Commands", &commands);
        if !self.examples.is_empty() {
            text.push_str("\nExamples:\n");
            for example in self.examples {
                text.push_str(&format!(
                    "  {}\n      {}\n",
                    example.input, example.explanation
                ));
            }
        }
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

fn flag_value(flag: &Flag) -> Option<&ValueKind> {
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
fn described(description: &str, kind: Option<&ValueKind>) -> String {
    match kind {
        Some(ValueKind::Choice(choices)) => {
            let words: Vec<&str> = choices.iter().map(|c| c.value).collect();
            format!("{description} ({})", words.join(", "))
        }
        _ => description.to_string(),
    }
}

/// A titled two-column list, aligned on its widest entry.
fn section(text: &mut String, title: &str, rows: &[(String, String)]) {
    if rows.is_empty() {
        return;
    }
    let width = rows
        .iter()
        .map(|(left, _)| left.chars().count())
        .max()
        .unwrap_or(0);
    text.push_str(&format!("\n{title}:\n"));
    for (left, right) in rows {
        text.push_str(format!("  {left:<width$}  {right}").trim_end());
        text.push('\n');
    }
}
