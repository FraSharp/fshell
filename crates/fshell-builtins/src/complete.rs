// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `complete` declares what a command's arguments complete to; `compgen`
//! generates candidates the way bash's does.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{
    Choices, CommandCompletion, Diagnostic, DynamicProvider, FlagCompletion, FxIndexMap, PathKind,
    SubcmdCompletion, Val,
};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature, Value,
    ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::sync::Arc;
use ustr::ustr;

const fn text_flag(
    id: &'static str,
    short: Option<char>,
    long: Option<&'static str>,
    name: &'static str,
    description: &'static str,
) -> Flag {
    Flag {
        id,
        short,
        long,
        aliases: &[],
        value: FlagValue::Required(Value {
            name,
            kind: ValueKind::Text,
        }),
        description,
    }
}

pub static COMPLETE: CommandSpec = CommandSpec {
    name: "complete",
    aliases: &[],
    summary: "Declare what a command's arguments complete to",
    description: "Adds a rule for COMMAND and saves it for later shells. With `--short` or \
        `--long` the rule declares a flag, whose value completes to the choices given; with \
        only `--context`, its last word is a subcommand offered after the words before it; \
        otherwise the choices are offered for COMMAND's operands. Choices are words \
        separated by commas or spaces (`--arguments`), the values of an expression \
        (`--function`, `--command`, or `--arguments '(EXPR)'`), files (`--files`) or \
        directories (`--dirs`). `--erase` removes COMMAND's rules; `--list`, or no \
        arguments, emits one record per rule.",
    notes: "",
    signature: Signature {
        flags: &[
            text_flag(
                "context",
                Some('c'),
                Some("context"),
                "WORDS",
                "The subcommands, space-separated, after which the rule applies",
            ),
            text_flag(
                "short",
                Some('s'),
                Some("short"),
                "LETTER",
                "A flag's short spelling, without the dash",
            ),
            text_flag(
                "long",
                None,
                Some("long"),
                "NAME",
                "A flag's long spelling, without the dashes",
            ),
            Flag {
                id: "description",
                short: Some('d'),
                long: Some("description"),
                aliases: &["desc"],
                value: FlagValue::Required(Value {
                    name: "TEXT",
                    kind: ValueKind::Text,
                }),
                description: "Shown next to the flag or subcommand",
            },
            text_flag(
                "arguments",
                Some('a'),
                Some("arguments"),
                "WORDS",
                "The choices: words, or `(EXPR)` for an expression's values",
            ),
            text_flag(
                "arguments",
                Some('W'),
                None,
                "WORDS",
                "The same, as bash spells it",
            ),
            text_flag(
                "function",
                Some('F'),
                Some("function"),
                "NAME",
                "The choices are the values the function NAME returns",
            ),
            text_flag(
                "function",
                Some('C'),
                Some("command"),
                "COMMAND",
                "The choices are the values COMMAND emits",
            ),
            Flag {
                id: "paths",
                short: Some('f'),
                long: Some("files"),
                aliases: &[],
                value: FlagValue::Set("files"),
                description: "The choices are files",
            },
            Flag {
                id: "paths",
                short: None,
                long: Some("dirs"),
                aliases: &[],
                value: FlagValue::Set("directories"),
                description: "The choices are directories",
            },
            Flag::switch(
                "erase",
                Some('e'),
                Some("erase"),
                "Remove every rule for COMMAND",
            ),
            Flag::switch("list", Some('l'), Some("list"), "One record per rule"),
        ],
        positionals: &[Positional {
            name: "COMMAND",
            kind: ValueKind::Text,
            description: "The command the rule is for",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "complete deploy -a 'staging,production'",
            explanation: "`deploy <TAB>` offers the two environments.",
        },
        Example {
            input: "complete deploy -s c --long config --files",
            explanation: "`deploy --config <TAB>` completes a file.",
        },
        Example {
            input: "complete git -c 'stash pop' -d 'Apply the last stash'",
            explanation: "`git stash <TAB>` offers `pop`.",
        },
        Example {
            input: "complete deploy -C 'ls envs | map name'",
            explanation: "The choices are the names in `envs`, read when completing.",
        },
    ],
    related: &["compgen", "bind"],
    contract: Contract {
        query: true,
        word_arguments: true,
        schema: Some(crate::schema::complete_schema),
        ..Contract::NONE
    },
};

pub fn complete_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let fail = |code, message: &str| {
        Err(Diagnostic::for_code(code, format!("complete: {message}"))
            .maybe_with_span(span.clone()))
    };
    let command = args.operand("COMMAND").map(Val::to_text);
    if args.flag("list") || args.is_empty() {
        let rows = {
            let registry = env.completions.read();
            let mut commands: Vec<&String> = registry.keys().collect();
            commands.sort();
            commands
                .into_iter()
                .filter(|name| command.as_ref().is_none_or(|wanted| wanted == *name))
                .flat_map(|name| rules(name, &registry[name]))
                .collect::<Vec<Val>>()
        };
        for row in rows {
            if tx
                .blocking_send(PipelinePayload::Data(Arc::new(row)))
                .is_err()
            {
                break;
            }
        }
        return Ok(());
    }
    let Some(command) = command else {
        return fail(
            ErrorCode::MissingArgument,
            "the COMMAND a rule is for is missing",
        );
    };
    if args.flag("erase") {
        if env.completions.write().remove(&command).is_none() {
            return fail(ErrorCode::NotFound, &format!("{command} has no rules"));
        }
        return fshell_engine::save_completions(env).map_err(Diagnostic::from);
    }

    let given = [
        args.values("arguments").len(),
        args.values("function").len(),
        args.values("paths").len(),
    ];
    if given.iter().sum::<usize>() > 1 {
        return fail(
            ErrorCode::InvalidArgument,
            "`--arguments`, `--function`, `--command`, `--files` and `--dirs` each give the choices; give one",
        );
    }
    let choices = if let Some(words) = args.text("arguments") {
        Some(Choices::Words(words.to_string()))
    } else if let Some(expression) = args.text("function") {
        Some(Choices::Words(format!("({expression})")))
    } else {
        args.text("paths").map(|kind| Choices::Paths {
            paths: if kind == "directories" {
                PathKind::Directories
            } else {
                PathKind::Files
            },
        })
    };
    let context: Vec<String> = args
        .text("context")
        .map(|words| words.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    let short = args.text("short").map(str::to_string);
    let long = args.text("long").map(str::to_string);
    let description = args.text("description").map(str::to_string);

    let rule = if short.is_some() || long.is_some() {
        Rule::Flag(FlagCompletion {
            parent_subcmds: context,
            short,
            long,
            desc: description,
            choices,
        })
    } else if let Some(choices) = choices {
        Rule::Provider(DynamicProvider {
            parent_subcmds: context,
            choices,
            cache_ms: None,
        })
    } else if let Some((name, parents)) = context.split_last() {
        Rule::Subcommand(SubcmdCompletion {
            parent_subcmds: parents.to_vec(),
            name: name.clone(),
            desc: description,
        })
    } else {
        return fail(
            ErrorCode::MissingArgument,
            "a rule declares a flag (`--short`, `--long`), a subcommand (`--context`) or the choices for operands",
        );
    };
    {
        let mut registry = env.completions.write();
        let completion = registry.entry(command).or_default();
        match rule {
            Rule::Flag(flag) => completion.flags.push(flag),
            Rule::Provider(provider) => completion.dynamic_providers.push(provider),
            Rule::Subcommand(subcommand) => completion.subcommands.push(subcommand),
        }
    }
    fshell_engine::save_completions(env).map_err(Diagnostic::from)
}

enum Rule {
    Flag(FlagCompletion),
    Provider(DynamicProvider),
    Subcommand(SubcmdCompletion),
}

/// One record per rule of `command`.
fn rules(command: &str, completion: &CommandCompletion) -> Vec<Val> {
    let row = |kind: &str,
               context: &[String],
               name: String,
               description: &Option<String>,
               choices: Option<&Choices>| {
        let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        map.insert(ustr("command"), Val::String(command.to_string()));
        map.insert(ustr("kind"), Val::String(kind.to_string()));
        map.insert(ustr("context"), Val::String(context.join(" ")));
        map.insert(ustr("name"), Val::String(name));
        map.insert(
            ustr("description"),
            description.clone().map_or(Val::Null, Val::String),
        );
        map.insert(
            ustr("choices"),
            choices.map_or(Val::Null, |choices| {
                Val::String(match choices {
                    Choices::Words(words) => words.clone(),
                    Choices::Paths {
                        paths: PathKind::Files,
                    } => "files".to_string(),
                    Choices::Paths {
                        paths: PathKind::Directories,
                    } => "directories".to_string(),
                })
            }),
        );
        Val::Map(map)
    };
    let subcommands = completion.subcommands.iter().map(|sub| {
        row(
            "subcommand",
            &sub.parent_subcmds,
            sub.name.clone(),
            &sub.desc,
            None,
        )
    });
    let flags = completion.flags.iter().map(|flag| {
        let spellings: Vec<String> = flag
            .short
            .iter()
            .map(|short| format!("-{short}"))
            .chain(flag.long.iter().map(|long| format!("--{long}")))
            .collect();
        row(
            "flag",
            &flag.parent_subcmds,
            spellings.join(" "),
            &flag.desc,
            flag.choices.as_ref(),
        )
    });
    let providers = completion.dynamic_providers.iter().map(|provider| {
        row(
            "operand",
            &provider.parent_subcmds,
            String::new(),
            &None,
            Some(&provider.choices),
        )
    });
    subcommands.chain(flags).chain(providers).collect()
}

pub static COMPGEN: CommandSpec = CommandSpec {
    name: "compgen",
    aliases: &[],
    summary: "Generate completion candidates",
    description: "Emits, sorted and without repeats, the candidates of each kind asked for \
        that start with PREFIX: the words of `-W`, variable names, aliases, builtins, files \
        or directories (a directory ends in `/`).",
    notes: "",
    signature: Signature {
        flags: &[
            Flag::switch("files", Some('f'), None, "Files and directories"),
            Flag::switch("dirs", Some('d'), None, "Directories"),
            Flag::switch("commands", Some('c'), None, "Builtins"),
            Flag::switch("builtins", Some('b'), None, "Builtins"),
            Flag::switch("variables", Some('v'), None, "Variable names"),
            Flag::switch("aliases", Some('a'), None, "Aliases"),
            Flag {
                id: "words",
                short: Some('W'),
                long: None,
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "WORDS",
                    kind: ValueKind::Text,
                }),
                description: "The space-separated words",
            },
        ],
        positionals: &[Positional {
            name: "PREFIX",
            kind: ValueKind::Text,
            description: "What every candidate starts with",
            required: false,
        }],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "compgen -W 'start stop status' st",
            explanation: "`start`, `status` and `stop`.",
        },
        Example {
            input: "compgen -d src/",
            explanation: "The directories in `src`.",
        },
    ],
    related: &["complete"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn compgen_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let prefix = args.operand("PREFIX").map(Val::to_text).unwrap_or_default();
    let prefix = prefix.as_str();
    let mut candidates: Vec<String> = Vec::new();
    let mut matching = |names: &mut dyn Iterator<Item = String>| {
        candidates.extend(names.filter(|name| name.starts_with(prefix)));
    };

    if let Some(words) = args.text("words") {
        matching(&mut words.split_whitespace().map(str::to_string));
    }
    if args.flag("variables") {
        matching(
            &mut env
                .vars
                .read()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .into_iter(),
        );
    }
    if args.flag("aliases") {
        matching(
            &mut env
                .aliases
                .read()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .into_iter(),
        );
    }
    if args.flag("builtins") || args.flag("commands") {
        matching(
            &mut env
                .builtins
                .read()
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .into_iter(),
        );
    }
    if args.flag("files") || args.flag("dirs") {
        let only_dirs = !args.flag("files");
        let (written, _) = prefix.rsplit_once('/').unwrap_or(("", prefix));
        let written = if prefix.contains('/') {
            format!("{written}/")
        } else {
            String::new()
        };
        let directory = if written.is_empty() {
            env.cwd()
        } else {
            env.resolve_path(&written)
        };
        if let Ok(entries) = std::fs::read_dir(directory) {
            for entry in entries.flatten() {
                let candidate = format!("{written}{}", entry.file_name().to_string_lossy());
                if !candidate.starts_with(prefix) {
                    continue;
                }
                let is_dir = entry.path().is_dir();
                if only_dirs && !is_dir {
                    continue;
                }
                candidates.push(if only_dirs {
                    format!("{candidate}/")
                } else {
                    candidate
                });
            }
        }
    }

    candidates.sort();
    candidates.dedup();
    for candidate in candidates {
        if tx
            .blocking_send(PipelinePayload::Data(Arc::new(Val::String(candidate))))
            .is_err()
        {
            break;
        }
    }
    Ok(())
}
