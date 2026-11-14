// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Parsing a command's arguments by its [`Signature`].

use super::{CommandSpec, FlagValue, OptionSyntax, Value, ValueKind};
use crate::suggestions::{MAX_SUGGESTION_DISTANCE, distance_within};
use fshell_core::{ErrorCode, FxIndexMap, ShellError, Val};
use std::fmt;

/// What a command line asks for.
#[derive(Debug)]
pub enum Invocation {
    Run(Arguments),
    /// `--help` was given to this command or subcommand.
    Help(&'static CommandSpec),
}

/// Arguments checked and converted by a signature.
#[derive(Debug)]
pub struct Arguments {
    spec: &'static CommandSpec,
    flags: FxIndexMap<&'static str, Vec<Val>>,
    operands: Vec<Val>,
    /// How many operands preceded `--`, when it was given.
    separator: Option<usize>,
    subcommand: Option<Box<Arguments>>,
}

impl Arguments {
    /// The command, or subcommand, these arguments are for.
    pub fn spec(&self) -> &'static CommandSpec {
        self.spec
    }

    /// Whether the command line gave no flag, operand or subcommand.
    pub fn is_empty(&self) -> bool {
        self.flags.is_empty() && self.operands.is_empty() && self.subcommand.is_none()
    }

    /// Whether any flag with this id was given.
    pub fn flag(&self, id: &str) -> bool {
        self.flags.contains_key(id)
    }

    /// How many times a flag with this id was given.
    pub fn count(&self, id: &str) -> usize {
        self.values(id).len()
    }

    /// The value of the last flag given with this id.
    pub fn value(&self, id: &str) -> Option<&Val> {
        self.values(id).last()
    }

    /// Every value given for this id, in order.
    pub fn values(&self, id: &str) -> &[Val] {
        self.flags.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn text(&self, id: &str) -> Option<&str> {
        match self.value(id)? {
            Val::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn int(&self, id: &str) -> Option<i64> {
        match self.value(id)? {
            Val::Int(n) => Some(*n),
            _ => None,
        }
    }

    /// Every operand, the positional ones followed by the rest.
    pub fn operands(&self) -> &[Val] {
        &self.operands
    }

    /// The positional operand declared under this name, when given.
    pub fn operand(&self, name: &str) -> Option<&Val> {
        let index = self
            .spec
            .signature
            .positionals
            .iter()
            .position(|p| p.name == name)?;
        self.operands.get(index)
    }

    /// The operands after the positional ones.
    pub fn rest(&self) -> &[Val] {
        let fixed = self.spec.signature.positionals.len();
        self.operands.get(fixed..).unwrap_or_default()
    }

    /// The operands given before `--`, or all of them without it. A command
    /// whose operands form a grammar of its own reads the words it gives
    /// meaning to only from these.
    pub fn operands_before_separator(&self) -> &[Val] {
        &self.operands[..self.separator.unwrap_or(self.operands.len())]
    }

    /// The operands given after `--`, which are to be taken literally.
    pub fn operands_after_separator(&self) -> &[Val] {
        &self.operands[self.separator.unwrap_or(self.operands.len())..]
    }

    /// The selected subcommand's arguments.
    pub fn subcommand(&self) -> Option<&Arguments> {
        self.subcommand.as_deref()
    }

    fn push(&mut self, id: &'static str, value: Val) {
        self.flags.entry(id).or_default().push(value);
    }
}

/// Arguments a signature does not admit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArgumentError {
    /// The command as invoked, with its subcommand (`git log`).
    pub command: String,
    pub usage: String,
    pub kind: ArgumentErrorKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgumentErrorKind {
    UnknownOption {
        option: String,
        suggestion: Option<String>,
    },
    UnexpectedValue {
        option: String,
    },
    MissingValue {
        option: String,
        value: &'static str,
    },
    InvalidValue {
        argument: String,
        value: String,
        expected: String,
    },
    UnknownSubcommand {
        name: String,
        suggestion: Option<String>,
    },
    MissingSubcommand,
    MissingOperand {
        name: &'static str,
    },
    UnexpectedOperand {
        value: String,
    },
}

impl fmt::Display for ArgumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let command = &self.command;
        match &self.kind {
            ArgumentErrorKind::UnknownOption { option, .. } => {
                write!(f, "{command}: unknown option '{option}'")
            }
            ArgumentErrorKind::UnexpectedValue { option } => {
                write!(f, "{command}: option '{option}' takes no value")
            }
            ArgumentErrorKind::MissingValue { option, value } => {
                write!(f, "{command}: option '{option}' requires a value ({value})")
            }
            ArgumentErrorKind::InvalidValue {
                argument,
                value,
                expected,
            } => write!(
                f,
                "{command}: invalid value '{value}' for {argument}: expected {expected}"
            ),
            ArgumentErrorKind::UnknownSubcommand { name, .. } => {
                write!(f, "{command}: unknown subcommand '{name}'")
            }
            ArgumentErrorKind::MissingSubcommand => write!(f, "{command}: missing subcommand"),
            ArgumentErrorKind::MissingOperand { name } => {
                write!(f, "{command}: missing operand {name}")
            }
            ArgumentErrorKind::UnexpectedOperand { value } => {
                write!(f, "{command}: unexpected operand '{value}'")
            }
        }
    }
}

impl std::error::Error for ArgumentError {}

impl From<ArgumentError> for ShellError {
    fn from(error: ArgumentError) -> Self {
        let code = match error.kind {
            ArgumentErrorKind::MissingValue { .. }
            | ArgumentErrorKind::MissingSubcommand
            | ArgumentErrorKind::MissingOperand { .. } => ErrorCode::MissingArgument,
            _ => ErrorCode::InvalidArgument,
        };
        let suggestion = match &error.kind {
            ArgumentErrorKind::UnknownOption { suggestion, .. }
            | ArgumentErrorKind::UnknownSubcommand { suggestion, .. } => suggestion.clone(),
            _ => None,
        };
        let shell_error =
            ShellError::new(code, error.to_string()).with_help(format!("usage: {}", error.usage));
        match suggestion {
            Some(suggestion) => shell_error.with_suggestion(suggestion),
            None => shell_error,
        }
    }
}

impl CommandSpec {
    /// Parse `args` by this command's signature.
    pub fn parse(&'static self, args: &[Val]) -> Result<Invocation, ArgumentError> {
        self.parse_as(self.name.to_string(), args)
    }

    fn parse_as(&'static self, command: String, args: &[Val]) -> Result<Invocation, ArgumentError> {
        let signature = &self.signature;
        let error = |kind| ArgumentError {
            usage: self.synopsis_as(&command),
            command: command.clone(),
            kind,
        };
        let mut parsed = Arguments {
            spec: self,
            flags: FxIndexMap::default(),
            operands: Vec::new(),
            separator: None,
            subcommand: None,
        };
        let mut options_open = signature.options != OptionSyntax::Verbatim;
        let mut i = 0;
        while let Some(arg) = args.get(i) {
            i += 1;
            if options_open {
                match arg {
                    Val::String(word) if word == "--" => {
                        options_open = false;
                        parsed.separator = Some(parsed.operands.len());
                        continue;
                    }
                    Val::String(word) if word.starts_with("--") => {
                        if let Some(help) = self
                            .long_option(&word[2..], args, &mut i, &mut parsed)
                            .map_err(error)?
                        {
                            return Ok(help);
                        }
                        continue;
                    }
                    Val::String(word) if word.len() > 1 && word.starts_with('-') => {
                        self.short_options(&word[1..], args, &mut i, &mut parsed)
                            .map_err(error)?;
                        continue;
                    }
                    Val::Int(n) if *n < 0 => {
                        if let Some(id) = signature.number_flag {
                            parsed.push(
                                id,
                                Val::Int(n.unsigned_abs().try_into().unwrap_or(i64::MAX)),
                            );
                            continue;
                        }
                    }
                    _ => {}
                }
            }

            if parsed.operands.is_empty() && !signature.subcommands.is_empty() {
                let sub = match arg {
                    Val::String(word) => signature
                        .subcommands
                        .iter()
                        .find(|s| s.names().any(|name| name == word)),
                    _ => None,
                };
                if let Some(sub) = sub {
                    let rest = args.get(i..).unwrap_or_default();
                    return match sub.parse_as(format!("{command} {}", sub.name), rest)? {
                        Invocation::Run(child) => {
                            parsed.subcommand = Some(Box::new(child));
                            Ok(Invocation::Run(parsed))
                        }
                        help => Ok(help),
                    };
                }
                if signature.positionals.is_empty() && signature.rest.is_none() {
                    let name = arg.to_text();
                    let suggestion =
                        closest(&name, signature.subcommands.iter().flat_map(|s| s.names()));
                    return Err(error(ArgumentErrorKind::UnknownSubcommand {
                        name,
                        suggestion,
                    }));
                }
            }

            let Some(positional) = signature
                .positionals
                .get(parsed.operands.len())
                .or(signature.rest.as_ref())
            else {
                return Err(error(ArgumentErrorKind::UnexpectedOperand {
                    value: arg.to_text(),
                }));
            };
            let value = positional.kind.convert(arg).ok_or_else(|| {
                error(ArgumentErrorKind::InvalidValue {
                    argument: positional.name.to_string(),
                    value: arg.to_text(),
                    expected: positional.kind.expected(),
                })
            })?;
            parsed.operands.push(value);
            if signature.options == OptionSyntax::Leading {
                options_open = false;
            }
        }

        if !signature.subcommands.is_empty()
            && !signature.subcommand_optional
            && signature.positionals.is_empty()
            && signature.rest.is_none()
        {
            return Err(error(ArgumentErrorKind::MissingSubcommand));
        }
        let given = parsed.operands.len();
        if let Some(missing) = signature
            .positionals
            .iter()
            .skip(given)
            .find(|p| p.required)
        {
            return Err(error(ArgumentErrorKind::MissingOperand {
                name: missing.name,
            }));
        }
        if let Some(rest) = &signature.rest
            && rest.required
            && given <= signature.positionals.len()
        {
            return Err(error(ArgumentErrorKind::MissingOperand { name: rest.name }));
        }
        Ok(Invocation::Run(parsed))
    }

    /// `--name`, `--name=value` or `--name value`; `body` follows the `--`.
    fn long_option(
        &'static self,
        body: &str,
        args: &[Val],
        next: &mut usize,
        parsed: &mut Arguments,
    ) -> Result<Option<Invocation>, ArgumentErrorKind> {
        let (name, attached) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        };
        let flags = self.signature.flags;
        let Some(flag) = flags
            .iter()
            .find(|f| f.long == Some(name) || f.aliases.contains(&name))
        else {
            if name == "help" && attached.is_none() {
                return Ok(Some(Invocation::Help(self)));
            }
            let longs = flags
                .iter()
                .flat_map(|f| f.long.iter().chain(f.aliases))
                .copied();
            return Err(ArgumentErrorKind::UnknownOption {
                option: format!("--{name}"),
                suggestion: closest(name, longs).map(|long| format!("--{long}")),
            });
        };
        let option = format!("--{name}");
        let value = match &flag.value {
            FlagValue::Switch | FlagValue::Set(_) if attached.is_some() => {
                return Err(ArgumentErrorKind::UnexpectedValue { option });
            }
            FlagValue::Switch => Val::Bool(true),
            FlagValue::Set(value) => Val::String((*value).to_string()),
            FlagValue::Required(value) => {
                let raw = match attached {
                    Some(text) => Val::String(text.to_string()),
                    None => take_value(args, next, &option, value)?,
                };
                convert(value, &raw, &option)?
            }
            FlagValue::Optional { value, bare } => match attached {
                Some(text) => convert(value, &Val::String(text.to_string()), &option)?,
                None => Val::String((*bare).to_string()),
            },
        };
        parsed.push(flag.id, value);
        Ok(None)
    }

    /// A cluster of short options (`-la`), one of which may end it with its
    /// value (`-n5`, `-k name`), or the `-N` form of the number flag.
    fn short_options(
        &'static self,
        body: &str,
        args: &[Val],
        next: &mut usize,
        parsed: &mut Arguments,
    ) -> Result<(), ArgumentErrorKind> {
        let signature = &self.signature;
        if let Some(id) = signature.number_flag
            && body.bytes().all(|b| b.is_ascii_digit())
        {
            let n = body
                .parse::<i64>()
                .map_err(|_| ArgumentErrorKind::InvalidValue {
                    argument: format!("-{body}"),
                    value: body.to_string(),
                    expected: ValueKind::Int.expected(),
                })?;
            parsed.push(id, Val::Int(n));
            return Ok(());
        }
        for (at, short) in body.char_indices() {
            let option = format!("-{short}");
            let Some(flag) = signature.flags.iter().find(|f| f.short == Some(short)) else {
                return Err(ArgumentErrorKind::UnknownOption {
                    option,
                    suggestion: None,
                });
            };
            let attached = &body[at + short.len_utf8()..];
            let value = match &flag.value {
                FlagValue::Switch => Val::Bool(true),
                FlagValue::Set(value) => Val::String((*value).to_string()),
                FlagValue::Required(value) => {
                    let raw = if attached.is_empty() {
                        take_value(args, next, &option, value)?
                    } else {
                        Val::String(attached.to_string())
                    };
                    parsed.push(flag.id, convert(value, &raw, &option)?);
                    return Ok(());
                }
                FlagValue::Optional { value, bare } => {
                    let value = if attached.is_empty() {
                        Val::String((*bare).to_string())
                    } else {
                        convert(value, &Val::String(attached.to_string()), &option)?
                    };
                    parsed.push(flag.id, value);
                    return Ok(());
                }
            };
            parsed.push(flag.id, value);
        }
        Ok(())
    }
}

fn take_value(
    args: &[Val],
    next: &mut usize,
    option: &str,
    value: &Value,
) -> Result<Val, ArgumentErrorKind> {
    let raw = args
        .get(*next)
        .ok_or_else(|| ArgumentErrorKind::MissingValue {
            option: option.to_string(),
            value: value.name,
        })?;
    *next += 1;
    Ok(raw.clone())
}

fn convert(value: &Value, raw: &Val, option: &str) -> Result<Val, ArgumentErrorKind> {
    value
        .kind
        .convert(raw)
        .ok_or_else(|| ArgumentErrorKind::InvalidValue {
            argument: option.to_string(),
            value: raw.to_text(),
            expected: value.kind.expected(),
        })
}

/// The candidate nearest to what was typed, when one is near enough.
fn closest<'a>(typed: &str, candidates: impl Iterator<Item = &'a str>) -> Option<String> {
    let target: Vec<char> = typed.chars().collect();
    let mut rows = Default::default();
    candidates
        .filter_map(|candidate| {
            distance_within(&target, candidate, MAX_SUGGESTION_DISTANCE, &mut rows)
                .map(|distance| (distance, candidate))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate.to_string())
}

impl ValueKind {
    /// `val` as this kind stores it, or `None` when it is not one.
    pub fn convert(&self, val: &Val) -> Option<Val> {
        match self {
            ValueKind::Any => Some(val.clone()),
            ValueKind::Text | ValueKind::Path => match val {
                Val::String(_) => Some(val.clone()),
                Val::Int(_) | Val::Float(_) | Val::Bool(_) => Some(Val::String(val.to_text())),
                _ => None,
            },
            ValueKind::Int => match val {
                Val::Int(_) => Some(val.clone()),
                Val::String(text) => text.parse().ok().map(Val::Int),
                _ => None,
            },
            ValueKind::Count => match val {
                Val::Int(n) if *n >= 0 => Some(val.clone()),
                Val::String(text)
                    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) =>
                {
                    text.parse().ok().map(Val::Int)
                }
                _ => None,
            },
            ValueKind::Number => match val {
                Val::Int(_) | Val::Float(_) => Some(val.clone()),
                Val::String(text) => text
                    .parse()
                    .map(Val::Int)
                    .or_else(|_| text.parse().map(Val::Float))
                    .ok(),
                _ => None,
            },
            ValueKind::Choice(choices) => {
                let word = match val {
                    Val::String(text) => text.as_str(),
                    _ => return None,
                };
                choices
                    .iter()
                    .find(|c| c.value == word || c.aliases.contains(&word))
                    .map(|c| Val::String(c.value.to_string()))
            }
            ValueKind::Custom { convert, .. } => convert(val),
        }
    }

    /// What this kind accepts, completing "expected …".
    pub fn expected(&self) -> String {
        match self {
            ValueKind::Any => "a value".to_string(),
            ValueKind::Text => "text".to_string(),
            ValueKind::Path => "a path".to_string(),
            ValueKind::Int => "an integer".to_string(),
            ValueKind::Count => "a non-negative integer".to_string(),
            ValueKind::Number => "a number".to_string(),
            ValueKind::Choice(choices) => {
                let words: Vec<_> = choices.iter().map(|c| format!("'{}'", c.value)).collect();
                format!("one of {}", words.join(", "))
            }
            ValueKind::Custom { expected, .. } => (*expected).to_string(),
        }
    }
}
