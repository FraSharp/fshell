// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Declarative command specifications.
//!
//! A [`CommandSpec`] is the single description of a builtin: its signature is
//! what the shell parses the arguments with, and the same value is what help,
//! completion and the reference documentation render. Nothing else restates
//! which options a command takes.

mod parse;
pub mod reference;
mod usage;

pub use parse::{ArgumentError, ArgumentErrorKind, Arguments, Invocation};
pub use usage::{DEFAULT_HELP_WIDTH, wrap_lines};

use crate::{InputPreference, contracts::RecordSchema};
use fshell_core::Val;

/// A command: what it is for, the arguments it takes, and how it is used.
#[derive(Debug)]
pub struct CommandSpec {
    pub name: &'static str,
    /// Other names the command, or subcommand, answers to (`ls` for `list`).
    pub aliases: &'static [&'static str],
    /// One line, shown in listings and completion.
    pub summary: &'static str,
    /// Markdown prose for help and the reference documentation.
    pub description: &'static str,
    /// Reference-only prose, rendered under `Details`; `--help` omits it.
    pub notes: &'static str,
    pub signature: Signature,
    pub examples: &'static [Example],
    /// Names of commands and help topics worth reading next.
    pub related: &'static [&'static str],
    pub contract: Contract,
}

/// How the shell runs a command, beyond the arguments it takes.
#[derive(Debug)]
pub struct Contract {
    /// The representation the command reads; the engine converts at its input
    /// edge into it, whatever the producer wrote.
    pub input: InputPreference,
    /// The command answers with records a downstream stage can query.
    pub query: bool,
    /// For a command that shares its name with a standard utility: which
    /// invocations remain the utility's.
    pub shadows: Option<Shadowing>,
    /// Ids of flags that are fsh extensions the POSIX builtin of the same name
    /// does not accept, as `export -U`. An invocation that gives one is this
    /// command's, so auto mode does not hand it to a builtin that rejects it.
    pub native_extensions: &'static [&'static str],
    /// The command takes shell words — paths, flags, names — so a number or
    /// boolean argument (`ls -1`, `cat 2024`) reaches it as its text.
    pub word_arguments: bool,
    /// The record fields the command emits, given its arguments, so a
    /// downstream stage can offer them (`ls | filter <TAB>`).
    pub schema: Option<RecordSchema>,
    /// The form the command's records take at a terminal, given the words it
    /// was invoked with, as a listing's flags decide its layout.
    pub presentation: PresentationHint,
}

impl Contract {
    /// Records in and out, no utility shadowed, arguments as evaluated.
    pub const NONE: Contract = Contract {
        input: InputPreference::Records,
        query: false,
        shadows: None,
        native_extensions: &[],
        word_arguments: false,
        schema: None,
        presentation: table,
    };
}

/// The generic record table, for a command that names no presentation of its
/// own.
pub const fn table(_words: &[Val]) -> Presentation {
    Presentation::Table
}

/// How a command that shares its name with a standard utility divides the
/// invocations between itself and the utility on PATH. Shadowing must never
/// take an interface away: an invocation the command's signature does not
/// admit is the utility's, and so is one these predicates hand over.
#[derive(Debug)]
pub struct Shadowing {
    /// Admitted arguments that still mean what only the utility does, as
    /// `tail +2` counts from the start.
    pub defers: Option<fn(&Arguments) -> bool>,
    /// Whether these arguments read standard input. A builtin's input is the
    /// pipeline feeding it, so with no pipeline such an invocation goes to the
    /// utility, which reads the shell's standard input.
    pub reads_stdin: Option<fn(&Arguments) -> bool>,
    /// Whether the utility presents the output nothing in the shell consumes
    /// ([`crate::Env::writes_directly`]): `git log` leaves its messages,
    /// colours and pager to `git`, keeping its records for pipelines.
    pub utility_presents: Option<fn(&Arguments) -> bool>,
}

impl Shadowing {
    /// Every admitted invocation is the command's, and it never reads
    /// standard input.
    pub const NONE: Shadowing = Shadowing {
        defers: None,
        reads_stdin: None,
        utility_presents: None,
    };
}

/// The arguments a command takes.
#[derive(Debug)]
pub struct Signature {
    pub flags: &'static [Flag],
    /// Operands in order; every required one precedes every optional one.
    pub positionals: &'static [Positional],
    /// Any number of further operands after `positionals`.
    pub rest: Option<Positional>,
    /// When present, the first operand names one of these and the remaining
    /// arguments are parsed by its signature. It may be omitted when this
    /// signature also takes operands or `subcommand_optional` says so.
    pub subcommands: &'static [CommandSpec],
    /// The command also does something of its own when no subcommand is
    /// named, as `theme` names the active theme.
    pub subcommand_optional: bool,
    pub options: OptionSyntax,
    /// The id of the flag that the obsolescent `-N` form sets, as in `head -5`
    /// for `head -n 5`. That flag takes an integer value.
    pub number_flag: Option<&'static str>,
}

impl Signature {
    /// No flags and no operands.
    pub const NONE: Signature = Signature {
        flags: &[],
        positionals: &[],
        rest: None,
        subcommands: &[],
        subcommand_optional: false,
        options: OptionSyntax::Anywhere,
        number_flag: None,
    };
}

/// Where options may appear among the operands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionSyntax {
    /// Before, between and after operands, until `--`.
    Anywhere,
    /// Only before the first operand. Everything from the first operand on is
    /// an operand, as for a command that runs another (`exec cmd -x`).
    Leading,
    /// Never: every argument is an operand. For grammars such as `test`
    /// where a leading `-` is part of an operand.
    Verbatim,
}

/// One option. Several flags may share an id when they are spellings of the
/// same setting, as `-S` is `--sort=size`.
#[derive(Debug)]
pub struct Flag {
    /// The key the parsed value is stored under in [`Arguments`].
    pub id: &'static str,
    pub short: Option<char>,
    pub long: Option<&'static str>,
    /// Further long spellings (`--colour` for `--color`).
    pub aliases: &'static [&'static str],
    pub value: FlagValue,
    pub description: &'static str,
}

impl Flag {
    /// A switch with a short and a long spelling.
    pub const fn switch(
        id: &'static str,
        short: Option<char>,
        long: Option<&'static str>,
        description: &'static str,
    ) -> Flag {
        Flag {
            id,
            short,
            long,
            aliases: &[],
            value: FlagValue::Switch,
            description,
        }
    }
}

/// What an option takes.
#[derive(Debug)]
pub enum FlagValue {
    /// Nothing. Each occurrence counts, so `-vv` is two.
    Switch,
    /// Nothing; it sets its id to this value, as `-S` sets `sort` to `size`.
    Set(&'static str),
    /// A value: `--key K`, `--key=K`, `-k K` or `-kK`.
    Required(Value),
    /// A value only when attached (`--color=never`); alone it means `bare`.
    Optional { value: Value, bare: &'static str },
}

/// A value an option or operand takes.
#[derive(Debug)]
pub struct Value {
    /// The placeholder shown in usage, such as `N` or `WHEN`.
    pub name: &'static str,
    pub kind: ValueKind,
}

/// How an argument is checked and converted before the handler sees it.
#[derive(Debug)]
pub enum ValueKind {
    /// Any value, unchanged: a list, a record, a number or text.
    Any,
    /// Text. A number or boolean is taken as its text.
    Text,
    /// A file system path, given as text.
    Path,
    /// An integer, given as one or as its text.
    Int,
    /// A non-negative integer, given as one or as its decimal digits.
    Count,
    /// An integer or a float, given as one or as its text.
    Number,
    /// One of a fixed set of words, stored as the choice's canonical value.
    Choice(&'static [Choice]),
    /// Converted by the command's own rule, which names what it expected on
    /// failure (a duration, a signal).
    Custom {
        expected: &'static str,
        convert: fn(&Val) -> Option<Val>,
    },
}

/// One accepted word of a [`ValueKind::Choice`].
#[derive(Debug)]
pub struct Choice {
    pub value: &'static str,
    /// Other words meaning the same (`yes` and `force` for `always`).
    pub aliases: &'static [&'static str],
    pub description: &'static str,
}

/// An operand.
#[derive(Debug)]
pub struct Positional {
    /// The placeholder shown in usage, such as `PATH`.
    pub name: &'static str,
    pub kind: ValueKind,
    pub description: &'static str,
    pub required: bool,
}

/// A command line and what it does.
#[derive(Debug)]
pub struct Example {
    pub input: &'static str,
    pub explanation: &'static str,
}

/// Resolves a command's presentation from the words it was given, as its
/// flags decide a listing's layout.
pub type PresentationHint = fn(&[Val]) -> Presentation;

/// How a command presents the records it produces at a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presentation {
    /// The generic record table.
    Table,
    /// A directory listing: a grid, the long form when every record carries
    /// its details, one entry per line when the words ask for a single
    /// column, or the indented tree of a walk.
    Listing { one_per_line: bool, tree: bool },
}

impl CommandSpec {
    /// The command's name followed by its aliases.
    pub fn names(&self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.name).chain(self.aliases.iter().copied())
    }

    /// Mistakes in the specification itself, each described in a sentence.
    /// A registered command has none; a test holds every one of them to that.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        self.collect_problems(self.name, &mut problems);
        problems
    }

    fn collect_problems(&self, path: &str, problems: &mut Vec<String>) {
        if self.examples.is_empty() && (self.contract.query || self.contract.schema.is_some()) {
            problems.push(format!(
                "{path}: a command with structured output needs an example"
            ));
        }
        let signature = &self.signature;
        let mut shorts = Vec::new();
        let mut longs = Vec::new();
        for flag in signature.flags {
            if flag.short.is_none() && flag.long.is_none() {
                problems.push(format!("{path}: flag `{}` has no spelling", flag.id));
            }
            if let Some(short) = flag.short {
                if shorts.contains(&short) {
                    problems.push(format!("{path}: `-{short}` is declared twice"));
                }
                shorts.push(short);
            }
            for long in flag.long.iter().chain(flag.aliases) {
                if longs.contains(long) {
                    problems.push(format!("{path}: `--{long}` is declared twice"));
                }
                longs.push(long);
            }
            if let FlagValue::Optional { .. } = flag.value
                && flag.long.is_none()
            {
                problems.push(format!(
                    "{path}: `{}` takes an optional value but has no long spelling to attach it to",
                    flag.id
                ));
            }
            if let FlagValue::Set(value) = flag.value
                && self.id_takes_values(flag.id)
                && !self.id_accepts(flag.id, value)
            {
                problems.push(format!(
                    "{path}: `{}` sets `{value}`, which no option with that id accepts",
                    flag.id
                ));
            }
        }
        for id in self.contract.native_extensions {
            if !signature.flags.iter().any(|flag| flag.id == *id) {
                problems.push(format!(
                    "{path}: `{id}` is declared a native extension but is not a flag"
                ));
            }
        }
        if let Some(id) = signature.number_flag {
            let takes_int = signature.flags.iter().any(|f| {
                f.id == id
                    && matches!(
                        f.value,
                        FlagValue::Required(Value {
                            kind: ValueKind::Int | ValueKind::Count,
                            ..
                        })
                    )
            });
            if !takes_int {
                problems.push(format!(
                    "{path}: the `-N` form sets `{id}`, which no option takes as an integer"
                ));
            }
        }
        if signature
            .positionals
            .windows(2)
            .any(|pair| !pair[0].required && pair[1].required)
        {
            problems.push(format!(
                "{path}: a required operand follows an optional one"
            ));
        }
        if signature.subcommand_optional && signature.subcommands.is_empty() {
            problems.push(format!(
                "{path}: an optional subcommand is declared without subcommands"
            ));
        }
        if !signature.subcommands.is_empty() && signature.options == OptionSyntax::Verbatim {
            problems.push(format!(
                "{path}: verbatim arguments cannot select a subcommand"
            ));
        }
        let mut names = Vec::new();
        for sub in signature.subcommands {
            for name in sub.names() {
                if names.contains(&name) {
                    problems.push(format!("{path}: subcommand `{name}` is declared twice"));
                }
                names.push(name);
            }
            sub.collect_problems(&format!("{path} {}", sub.name), problems);
        }
    }

    /// Whether some flag with this id takes a value.
    fn id_takes_values(&self, id: &str) -> bool {
        self.signature.flags.iter().any(|f| {
            f.id == id && matches!(f.value, FlagValue::Required(_) | FlagValue::Optional { .. })
        })
    }

    /// Whether some flag with this id takes `value`.
    fn id_accepts(&self, id: &str, value: &str) -> bool {
        self.signature.flags.iter().any(|f| {
            f.id == id
                && match &f.value {
                    FlagValue::Required(v) | FlagValue::Optional { value: v, .. } => {
                        v.kind.accepts_word(value)
                    }
                    FlagValue::Set(_) | FlagValue::Switch => false,
                }
        })
    }
}

impl ValueKind {
    fn accepts_word(&self, word: &str) -> bool {
        self.convert(&Val::String(word.to_string())).is_some()
    }
}

#[cfg(test)]
mod tests;
