// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use super::*;
use fshell_core::{Diagnostic, ErrorCode};

const fn spec(name: &'static str, signature: Signature) -> CommandSpec {
    CommandSpec {
        name,
        aliases: &[],
        summary: "",
        description: "",
        signature,
        examples: &[],
        related: &[],
        contract: Contract::NONE,
    }
}

const FILE: Positional = Positional {
    name: "FILE",
    kind: ValueKind::Path,
    description: "",
    required: false,
};

static HEAD: CommandSpec = spec(
    "head",
    Signature {
        flags: &[Flag {
            id: "lines",
            short: Some('n'),
            long: Some("lines"),
            aliases: &[],
            value: FlagValue::Required(Value {
                name: "N",
                kind: ValueKind::Int,
            }),
            description: "",
        }],
        rest: Some(FILE),
        number_flag: Some("lines"),
        ..Signature::NONE
    },
);

const WHEN: &[Choice] = &[
    Choice {
        value: "always",
        aliases: &["yes", "force"],
        description: "",
    },
    Choice {
        value: "never",
        aliases: &["no", "none"],
        description: "",
    },
];

const SORT: &[Choice] = &[
    Choice {
        value: "size",
        aliases: &[],
        description: "",
    },
    Choice {
        value: "time",
        aliases: &[],
        description: "",
    },
];

static LS: CommandSpec = spec(
    "ls",
    Signature {
        flags: &[
            Flag::switch("all", Some('a'), Some("all"), ""),
            Flag::switch("long", Some('l'), Some("long"), ""),
            Flag::switch("reverse", Some('r'), Some("reverse"), ""),
            Flag {
                id: "sort",
                short: None,
                long: Some("sort"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "WORD",
                    kind: ValueKind::Choice(SORT),
                }),
                description: "",
            },
            Flag {
                id: "sort",
                short: Some('S'),
                long: None,
                aliases: &[],
                value: FlagValue::Set("size"),
                description: "",
            },
            Flag {
                id: "color",
                short: None,
                long: Some("color"),
                aliases: &["colour"],
                value: FlagValue::Optional {
                    value: Value {
                        name: "WHEN",
                        kind: ValueKind::Choice(WHEN),
                    },
                    bare: "always",
                },
                description: "",
            },
            Flag {
                id: "exclude",
                short: Some('I'),
                long: Some("ignore"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "GLOB",
                    kind: ValueKind::Text,
                }),
                description: "",
            },
        ],
        rest: Some(FILE),
        ..Signature::NONE
    },
);

static EXEC: CommandSpec = spec(
    "exec",
    Signature {
        flags: &[Flag::switch("clear", Some('c'), None, "")],
        rest: Some(Positional {
            name: "COMMAND",
            kind: ValueKind::Any,
            description: "",
            required: true,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
);

static TEST: CommandSpec = spec(
    "test",
    Signature {
        rest: Some(Positional {
            name: "EXPRESSION",
            kind: ValueKind::Any,
            description: "",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
);

const OLD: Positional = Positional {
    name: "OLD",
    kind: ValueKind::Path,
    description: "",
    required: true,
};

static DIFF: CommandSpec = spec(
    "diff",
    Signature {
        positionals: &[
            OLD,
            Positional {
                name: "NEW",
                kind: ValueKind::Path,
                description: "",
                required: true,
            },
        ],
        ..Signature::NONE
    },
);

static GIT: CommandSpec = spec(
    "git",
    Signature {
        flags: &[Flag::switch("quiet", Some('q'), None, "")],
        subcommands: &[
            spec(
                "log",
                Signature {
                    flags: &[Flag {
                        id: "count",
                        short: Some('n'),
                        long: Some("max-count"),
                        aliases: &[],
                        value: FlagValue::Required(Value {
                            name: "N",
                            kind: ValueKind::Int,
                        }),
                        description: "",
                    }],
                    ..Signature::NONE
                },
            ),
            spec("status", Signature::NONE),
        ],
        ..Signature::NONE
    },
);

fn words(words: &[&str]) -> Vec<Val> {
    words
        .iter()
        .map(|w| Val::String((*w).to_string()))
        .collect()
}

fn text(value: &str) -> Val {
    Val::String(value.to_string())
}

fn run(spec: &'static CommandSpec, args: &[Val]) -> Result<Arguments, ArgumentError> {
    match spec.parse(args)? {
        Invocation::Run(arguments) => Ok(arguments),
        Invocation::Help(spec) => Err(ArgumentError {
            command: format!("unexpected help for {}", spec.name),
            usage: String::new(),
            kind: ArgumentErrorKind::MissingSubcommand,
        }),
    }
}

fn kind(spec: &'static CommandSpec, args: &[Val]) -> Option<ArgumentErrorKind> {
    spec.parse(args).err().map(|error| error.kind)
}

#[test]
fn a_value_is_taken_separate_attached_long_or_as_the_number_form() -> Result<(), ArgumentError> {
    for args in [
        words(&["-n", "5"]),
        words(&["-n5"]),
        words(&["--lines=5"]),
        words(&["--lines", "5"]),
        words(&["-5"]),
        vec![Val::Int(-5)],
        vec![text("-n"), Val::Int(5)],
    ] {
        let parsed = run(&HEAD, &args)?;
        assert_eq!(parsed.int("lines"), Some(5), "{args:?}");
        assert!(parsed.operands().is_empty(), "{args:?}");
    }
    let parsed = run(&HEAD, &words(&["a", "-n", "2", "b"]))?;
    assert_eq!(parsed.int("lines"), Some(2));
    assert_eq!(parsed.rest(), words(&["a", "b"]).as_slice());
    Ok(())
}

#[test]
fn a_bad_or_missing_value_and_an_unknown_option_are_errors() {
    assert_eq!(
        kind(&HEAD, &words(&["-n", "x"])),
        Some(ArgumentErrorKind::InvalidValue {
            argument: "-n".into(),
            value: "x".into(),
            expected: "an integer".into(),
        })
    );
    assert_eq!(
        kind(&HEAD, &words(&["--lines"])),
        Some(ArgumentErrorKind::MissingValue {
            option: "--lines".into(),
            value: "N",
        })
    );
    assert_eq!(
        kind(&HEAD, &words(&["-c", "3"])),
        Some(ArgumentErrorKind::UnknownOption {
            option: "-c".into(),
            suggestion: None,
        })
    );
}

#[test]
fn short_switches_cluster_and_options_mix_with_operands() -> Result<(), ArgumentError> {
    let parsed = run(&LS, &words(&["src", "-la", "docs", "-r"]))?;
    assert!(parsed.flag("all") && parsed.flag("long") && parsed.flag("reverse"));
    assert_eq!(parsed.operands(), words(&["src", "docs"]).as_slice());

    let parsed = run(&LS, &words(&["-la", "-Iglob", "-I", "other"]))?;
    assert_eq!(
        parsed.values("exclude"),
        words(&["glob", "other"]).as_slice()
    );
    Ok(())
}

#[test]
fn spellings_of_one_setting_share_its_id_and_the_last_wins() -> Result<(), ArgumentError> {
    assert_eq!(run(&LS, &words(&["-S"]))?.text("sort"), Some("size"));
    assert_eq!(
        run(&LS, &words(&["-S", "--sort=time"]))?.text("sort"),
        Some("time")
    );
    assert_eq!(
        run(&LS, &words(&["--sort", "time", "-S"]))?.text("sort"),
        Some("size")
    );
    assert_eq!(
        kind(&LS, &words(&["--sort=name"])),
        Some(ArgumentErrorKind::InvalidValue {
            argument: "--sort".into(),
            value: "name".into(),
            expected: "one of `size`, `time`".into(),
        })
    );
    Ok(())
}

#[test]
fn an_optional_value_is_attached_or_bare_and_choices_canonicalise() -> Result<(), ArgumentError> {
    assert_eq!(
        run(&LS, &words(&["--color"]))?.text("color"),
        Some("always")
    );
    assert_eq!(
        run(&LS, &words(&["--colour=no"]))?.text("color"),
        Some("never")
    );
    // A bare optional value never consumes the next word.
    let parsed = run(&LS, &words(&["--color", "never"]))?;
    assert_eq!(parsed.text("color"), Some("always"));
    assert_eq!(parsed.operands(), words(&["never"]).as_slice());
    assert_eq!(
        kind(&LS, &words(&["-a=x"])),
        Some(ArgumentErrorKind::UnknownOption {
            option: "-=".into(),
            suggestion: None,
        })
    );
    assert_eq!(
        kind(&LS, &words(&["--all=yes"])),
        Some(ArgumentErrorKind::UnexpectedValue {
            option: "--all".into()
        })
    );
    Ok(())
}

#[test]
fn double_dash_ends_options_and_a_lone_dash_is_an_operand() -> Result<(), ArgumentError> {
    let parsed = run(&LS, &words(&["-a", "--", "-l", "-"]))?;
    assert!(parsed.flag("all") && !parsed.flag("long"));
    assert_eq!(parsed.operands(), words(&["-l", "-"]).as_slice());
    Ok(())
}

#[test]
fn an_unknown_long_option_suggests_the_nearest_spelling() {
    assert_eq!(
        kind(&LS, &words(&["--revers"])),
        Some(ArgumentErrorKind::UnknownOption {
            option: "--revers".into(),
            suggestion: Some("--reverse".into()),
        })
    );
    assert_eq!(
        kind(&LS, &words(&["--zzzzzz"])),
        Some(ArgumentErrorKind::UnknownOption {
            option: "--zzzzzz".into(),
            suggestion: None,
        })
    );
}

#[test]
fn help_is_answered_for_the_command_or_subcommand_given() -> Result<(), ArgumentError> {
    assert!(matches!(
        LS.parse(&words(&["-a", "--help"]))?,
        Invocation::Help(spec) if spec.name == "ls"
    ));
    assert!(matches!(
        GIT.parse(&words(&["log", "--help"]))?,
        Invocation::Help(spec) if spec.name == "log"
    ));
    // After `--`, and for a verbatim grammar, it is an operand.
    assert_eq!(
        run(&LS, &words(&["--", "--help"]))?.operands(),
        words(&["--help"]).as_slice()
    );
    assert_eq!(
        run(&TEST, &words(&["--help"]))?.operands(),
        words(&["--help"]).as_slice()
    );
    Ok(())
}

#[test]
fn leading_options_stop_at_the_first_operand() -> Result<(), ArgumentError> {
    let parsed = run(&EXEC, &words(&["-c", "cmd", "-c", "--x"]))?;
    assert_eq!(parsed.count("clear"), 1);
    assert_eq!(parsed.rest(), words(&["cmd", "-c", "--x"]).as_slice());
    assert_eq!(
        kind(&EXEC, &words(&["-c"])),
        Some(ArgumentErrorKind::MissingOperand { name: "COMMAND" })
    );
    Ok(())
}

#[test]
fn verbatim_arguments_are_all_operands_unchanged() -> Result<(), ArgumentError> {
    let args = vec![text("-f"), text("--"), Val::Int(-3), Val::List(vec![])];
    assert_eq!(run(&TEST, &args)?.operands(), args.as_slice());
    Ok(())
}

#[test]
fn operand_arity_is_checked() -> Result<(), ArgumentError> {
    let parsed = run(&DIFF, &[text("a"), Val::Int(2)])?;
    assert_eq!(parsed.operand("OLD"), Some(&text("a")));
    assert_eq!(parsed.operand("NEW"), Some(&text("2")));
    assert_eq!(
        kind(&DIFF, &words(&["a"])),
        Some(ArgumentErrorKind::MissingOperand { name: "NEW" })
    );
    assert_eq!(
        kind(&DIFF, &words(&["a", "b", "c"])),
        Some(ArgumentErrorKind::UnexpectedOperand { value: "c".into() })
    );
    assert_eq!(
        kind(&DIFF, &[text("a"), Val::List(vec![])]),
        Some(ArgumentErrorKind::InvalidValue {
            argument: "NEW".into(),
            value: Val::List(vec![]).to_text(),
            expected: "a path".into(),
        })
    );
    Ok(())
}

#[test]
fn the_operands_are_divided_where_the_separator_was() -> Result<(), ArgumentError> {
    let parsed = run(&GIT, &words(&["-q", "log", "-n", "3"]))?;
    let log = parsed.subcommand();
    assert_eq!(log.map(|log| log.operands_after_separator().len()), Some(0));

    static FIND: CommandSpec = spec(
        "find",
        Signature {
            rest: Some(FILE),
            ..Signature::NONE
        },
    );
    let parsed = run(&FIND, &words(&["name", "--", "size"]))?;
    assert_eq!(parsed.operands_before_separator(), words(&["name"]));
    assert_eq!(parsed.operands_after_separator(), words(&["size"]));
    let parsed = run(&FIND, &words(&["name"]))?;
    assert_eq!(parsed.operands_before_separator(), words(&["name"]));
    assert!(parsed.operands_after_separator().is_empty());
    Ok(())
}

#[test]
fn a_subcommand_takes_the_arguments_after_it() -> Result<(), ArgumentError> {
    let parsed = run(&GIT, &words(&["-q", "log", "-n", "3"]))?;
    assert!(parsed.flag("quiet"));
    let log = parsed.subcommand();
    assert_eq!(log.map(|log| log.spec().name), Some("log"));
    assert_eq!(log.and_then(|log| log.int("count")), Some(3));
    assert_eq!(
        kind(&GIT, &words(&["log", "-q"])),
        Some(ArgumentErrorKind::UnknownOption {
            option: "-q".into(),
            suggestion: None,
        })
    );
    assert_eq!(
        kind(&GIT, &words(&["lgo"])),
        Some(ArgumentErrorKind::UnknownSubcommand {
            name: "lgo".into(),
            suggestion: Some("log".into()),
        })
    );
    assert_eq!(kind(&GIT, &[]), Some(ArgumentErrorKind::MissingSubcommand));
    Ok(())
}

#[test]
fn an_argument_error_is_a_shell_error_with_usage_and_suggestion() -> Result<(), &'static str> {
    let Err(error) = GIT.parse(&words(&["log", "--max-cuont"])) else {
        return Err("an unknown option parsed");
    };
    assert_eq!(error.command, "git log");
    let shell_error = Diagnostic::from(error);
    assert_eq!(shell_error.code(), ErrorCode::InvalidArgument);
    assert_eq!(
        shell_error.message(),
        "git log: unknown option `--max-cuont`"
    );
    assert_eq!(shell_error.help(), Some("usage: git log [OPTION]..."));
    assert_eq!(shell_error.suggestions(), ["--max-count"]);

    let Err(error) = DIFF.parse(&[]) else {
        return Err("missing operands parsed");
    };
    assert_eq!(Diagnostic::from(error).code(), ErrorCode::MissingArgument);
    Ok(())
}

#[test]
fn synopsis_and_flag_forms_render_the_signature() {
    assert_eq!(HEAD.synopsis(), "head [OPTION]... [FILE]...");
    assert_eq!(EXEC.synopsis(), "exec [OPTION]... COMMAND...");
    assert_eq!(DIFF.synopsis(), "diff OLD NEW");
    assert_eq!(GIT.synopsis(), "git [OPTION]... COMMAND");
    let forms: Vec<_> = LS.signature.flags.iter().map(Flag::forms).collect();
    assert_eq!(
        forms,
        [
            "-a, --all",
            "-l, --long",
            "-r, --reverse",
            "--sort WORD",
            "-S",
            "--color[=WHEN], --colour[=WHEN]",
            "-I GLOB, --ignore GLOB",
        ]
    );
}

#[test]
fn well_formed_specifications_have_no_problems() {
    for spec in [&HEAD, &LS, &EXEC, &TEST, &DIFF, &GIT] {
        assert_eq!(spec.problems(), Vec::<String>::new(), "{}", spec.name);
    }
}

/// A command whose answer is records is described by how it is asked, which
/// its signature cannot say on its own: one example is the least help it can
/// give.
#[test]
fn a_structured_output_specification_needs_an_example() {
    fn no_fields(_words: &[Val]) -> Option<&'static [crate::Field]> {
        None
    }
    const QUERY: Contract = Contract {
        query: true,
        ..Contract::NONE
    };
    const FIELDS: Contract = Contract {
        schema: Some(no_fields),
        ..Contract::NONE
    };
    const DOCUMENTED: &[Example] = &[Example {
        input: "ps | map pid",
        explanation: "Every process's pid.",
    }];
    for (undocumented, documented) in [(QUERY, QUERY), (FIELDS, FIELDS)] {
        assert_eq!(
            CommandSpec {
                contract: undocumented,
                ..spec("ps", Signature::NONE)
            }
            .problems(),
            ["ps: a command with structured output needs an example"]
        );
        assert_eq!(
            CommandSpec {
                contract: documented,
                examples: DOCUMENTED,
                ..spec("ps", Signature::NONE)
            }
            .problems(),
            Vec::<String>::new()
        );
    }
}

#[test]
fn specification_mistakes_are_reported() {
    static BROKEN: CommandSpec = spec(
        "broken",
        Signature {
            flags: &[
                Flag::switch("a", Some('a'), Some("all"), ""),
                Flag::switch("b", Some('a'), Some("all"), ""),
                Flag {
                    id: "sort",
                    short: Some('S'),
                    long: None,
                    aliases: &[],
                    value: FlagValue::Set("size"),
                    description: "",
                },
                Flag {
                    id: "sort",
                    short: None,
                    long: Some("sort"),
                    aliases: &[],
                    value: FlagValue::Required(Value {
                        name: "WORD",
                        kind: ValueKind::Choice(WHEN),
                    }),
                    description: "",
                },
                // A mode set by switches alone needs no option taking values.
                Flag {
                    id: "mode",
                    short: Some('m'),
                    long: None,
                    aliases: &[],
                    value: FlagValue::Set("fast"),
                    description: "",
                },
            ],
            positionals: &[FILE, OLD],
            number_flag: Some("a"),
            subcommands: &[
                spec("x", Signature::NONE),
                CommandSpec {
                    aliases: &["x"],
                    ..spec("y", Signature::NONE)
                },
            ],
            ..Signature::NONE
        },
    );
    assert_eq!(
        BROKEN.problems(),
        [
            "broken: `-a` is declared twice",
            "broken: `--all` is declared twice",
            "broken: `sort` sets `size`, which no option with that id accepts",
            "broken: the `-N` form sets `a`, which no option takes as an integer",
            "broken: a required operand follows an optional one",
            "broken: subcommand `x` is declared twice",
        ]
    );
}

/// `sh` stands in for any shadowed utility: it exists on every PATH.
static SH: CommandSpec = CommandSpec {
    contract: Contract {
        shadows: Some(Shadowing {
            defers: Some(|args| args.flag("defer")),
            reads_stdin: Some(|args| args.operands().is_empty()),
            utility_presents: Some(|args| args.flag("presented")),
        }),
        word_arguments: true,
        ..Contract::NONE
    },
    ..spec(
        "sh",
        Signature {
            flags: &[
                Flag::switch("defer", Some('d'), None, ""),
                Flag::switch("presented", Some('p'), None, ""),
            ],
            rest: Some(FILE),
            ..Signature::NONE
        },
    )
};

#[test]
fn a_specified_builtin_declines_what_its_utility_owns() {
    let mut env = crate::Env::for_command();
    env.register_command(&SH, |_, _, _, _, _| Ok(()));
    let declines = |env: &crate::Env, args: &[&str], piped: bool| {
        env.builtin_declines("sh", &words(args), piped)
    };

    assert!(!declines(&env, &["file"], false), "admitted");
    assert!(declines(&env, &["-x", "file"], false), "not admitted");
    assert!(declines(&env, &["--help"], false), "the utility's help");
    assert!(declines(&env, &["-d", "file"], false), "deferred");
    assert!(declines(&env, &[], false), "reads the shell's stdin");
    assert!(!declines(&env, &[], true), "reads the pipeline");

    assert!(
        !declines(&env, &["-p", "file"], true),
        "a later stage consumes it"
    );
    env.is_last_stage = true;
    assert!(declines(&env, &["-p", "file"], true), "presented directly");
    env.is_captured = true;
    assert!(!declines(&env, &["-p", "file"], true), "captured");

    // An alias shadowing the builtin carries none of its specification.
    env.register_alias("sh", "echo");
    assert!(env.command_spec("sh").is_none());
    assert!(!declines(&env, &["-x"], false));
}

#[test]
fn registration_parses_before_the_handler_and_owns_the_contract() -> Result<(), &'static str> {
    let env = crate::Env::for_command();
    env.register_command(&HEAD, |_, args, _, _, _| {
        assert_eq!(args.int("lines"), Some(3));
        Ok(())
    });
    assert!(env.command_spec("head").is_some());
    assert!(
        env.builtin_contract("head")
            .is_some_and(|contract| !contract.word_arguments)
    );
    let handler = env.get_builtin("head").ok_or("head is not registered")?;
    let (output, _input) = tokio::sync::mpsc::channel(1);
    assert!(handler(None, words(&["-3"]), &env, output.clone().into(), None).is_ok());

    let file = std::sync::Arc::new(fshell_core::SourceFile::command_line("head -x"));
    let span = fshell_core::Span::new(file.clone(), fshell_core::SpanRange::new(4, 2));
    let error = handler(None, words(&["-x"]), &env, output.into(), Some(span)).err();
    assert_eq!(
        error.as_ref().map(|e| e.code()),
        Some(ErrorCode::InvalidArgument)
    );
    let reported = error
        .as_ref()
        .and_then(|e| e.labels().first().map(|label| label.range))
        .expect("handler error span");
    assert_eq!((reported.offset(), reported.len()), (4, 2));
    assert!(
        error
            .as_ref()
            .and_then(|e| e.labels().first().map(|label| label.source.clone()))
            .is_some_and(|source| std::sync::Arc::ptr_eq(&source, &file))
    );

    // Registering a plain handler under the name drops the specification.
    env.register_builtin("head", std::sync::Arc::new(|_, _, _, _, _| Ok(())));
    assert!(env.command_spec("head").is_none());
    Ok(())
}

static THEME: CommandSpec = CommandSpec {
    aliases: &["colors"],
    ..spec(
        "theme",
        Signature {
            subcommands: &[CommandSpec {
                aliases: &["ls"],
                ..spec("list", Signature::NONE)
            }],
            subcommand_optional: true,
            ..Signature::NONE
        },
    )
};

#[test]
fn an_alias_selects_the_subcommand_it_names() -> Result<(), ArgumentError> {
    let parsed = run(&THEME, &words(&["ls"]))?;
    assert_eq!(parsed.subcommand().map(|sub| sub.spec().name), Some("list"));
    assert_eq!(
        kind(&THEME, &words(&["lz"])),
        Some(ArgumentErrorKind::UnknownSubcommand {
            name: "lz".into(),
            suggestion: Some("ls".into()),
        })
    );
    assert!(THEME.help_text().contains("  list, ls"));
    assert!(run(&THEME, &[])?.subcommand().is_none());
    assert_eq!(THEME.synopsis(), "theme [COMMAND]");
    assert_eq!(kind(&GIT, &[]), Some(ArgumentErrorKind::MissingSubcommand));
    static LONELY: CommandSpec = spec(
        "lonely",
        Signature {
            subcommand_optional: true,
            ..Signature::NONE
        },
    );
    assert_eq!(
        LONELY.problems(),
        ["lonely: an optional subcommand is declared without subcommands"]
    );
    Ok(())
}

#[test]
fn a_command_is_registered_under_each_of_its_names() {
    let env = crate::Env::for_command();
    env.register_command(&THEME, |_, _, _, _, _| Ok(()));
    for name in ["theme", "colors"] {
        assert!(env.get_builtin(name).is_some(), "{name} has no handler");
        assert!(env.command_spec(name).is_some(), "{name} has no spec");
    }
}

#[tokio::test]
async fn async_registration_parses_before_the_future_runs() -> Result<(), &'static str> {
    let env = crate::Env::for_command();
    env.register_async_command(&HEAD, |_, args, _, _, _| async move {
        assert_eq!(args.int("lines"), Some(3));
        Ok(())
    });
    assert!(env.command_spec("head").is_some());
    let handler = env
        .get_async_builtin("head")
        .ok_or("head is not registered")?;
    let (output, _input) = tokio::sync::mpsc::channel(1);
    let ran = handler(
        None,
        words(&["-3"]),
        env.clone(),
        output.clone().into(),
        None,
    )
    .await;
    assert!(ran.is_ok());

    let file = std::sync::Arc::new(fshell_core::SourceFile::command_line("head -x"));
    let span = fshell_core::Span::new(file.clone(), fshell_core::SpanRange::new(4, 2));
    let error = handler(None, words(&["-x"]), env.clone(), output.into(), Some(span))
        .await
        .err();
    assert_eq!(
        error.as_ref().map(|e| e.code()),
        Some(ErrorCode::InvalidArgument)
    );
    let reported = error
        .as_ref()
        .and_then(|e| e.labels().first().map(|label| label.range))
        .expect("handler error span");
    assert_eq!((reported.offset(), reported.len()), (4, 2));
    assert!(
        error
            .as_ref()
            .and_then(|e| e.labels().first().map(|label| label.source.clone()))
            .is_some_and(|source| std::sync::Arc::ptr_eq(&source, &file))
    );

    env.register_async_builtin("head", |_, _, _, _, _| async { Ok(()) });
    assert!(env.command_spec("head").is_none());
    Ok(())
}

#[test]
fn help_text_renders_every_part_of_the_specification() {
    static DOCUMENTED: CommandSpec = CommandSpec {
        summary: "Show the first lines",
        description: "Stops early.",
        examples: &[Example {
            input: "head -3 f",
            explanation: "Three lines.",
        }],
        ..spec(
            "head",
            Signature {
                flags: &[Flag {
                    id: "color",
                    short: None,
                    long: Some("color"),
                    aliases: &[],
                    value: FlagValue::Optional {
                        value: Value {
                            name: "WHEN",
                            kind: ValueKind::Choice(WHEN),
                        },
                        bare: "always",
                    },
                    description: "Colour output",
                }],
                rest: Some(Positional {
                    description: "Files to read",
                    ..FILE
                }),
                ..Signature::NONE
            },
        )
    };
    assert_eq!(
        DOCUMENTED.help_text(),
        "head - Show the first lines\n\
         \n\
         Usage: head [OPTION]... [FILE]...\n\
         \n\
         Examples:\n\
         \x20 head -3 f\n\
         \x20   Three lines.\n\
         \n\
         Stops early.\n\
         \n\
         Arguments:\n\
         \x20 --color[=WHEN]  Colour output (always, never)\n\
         \x20 FILE            Files to read\n"
    );
}

static WRAPPED: CommandSpec = CommandSpec {
    summary: "Sort records by a field",
    description: "Sorts the records of a pipeline by the field a key names, descending \
        with the reverse switch, and carries the details of every record through \
        unchanged so that a following stage reads them whole.",
    examples: &[
        Example {
            input: "ls | sort -k size -r",
            explanation: "Every entry, largest first, with the details.",
        },
        Example {
            input: "ps | sort -k pid",
            explanation: "The processes in pid order.",
        },
    ],
    signature: Signature {
        flags: &[
            Flag::switch("all", Some('a'), Some("all"), "Include every record"),
            Flag {
                id: "key",
                short: Some('k'),
                long: Some("key"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FIELD",
                    kind: ValueKind::Text,
                }),
                description: "The field to sort by",
            },
            Flag {
                id: "spread",
                short: None,
                long: Some("a-very-long-option-name-taking-a-value"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "VALUE",
                    kind: ValueKind::Text,
                }),
                description: "An option whose form leaves no room beside it",
            },
        ],
        positionals: &[Positional {
            name: "FIELD",
            description: "A field to sort by",
            kind: ValueKind::Text,
            required: false,
        }],
        subcommands: &[CommandSpec {
            summary: "List the fields",
            ..spec("list", Signature::NONE)
        }],
        subcommand_optional: true,
        ..Signature::NONE
    },
    ..spec("sort", Signature::NONE)
};

#[test]
fn help_leads_with_the_name_and_usage_then_examples_and_the_rest() {
    for (text, width) in [
        (WRAPPED.help_text_at(80), 80usize),
        (WRAPPED.help_text_at(30), 30),
    ] {
        let position = |needle: &str| text.find(needle).expect(needle);
        assert!(position("sort - Sort records by a field") < position("Usage:"));
        assert!(position("Usage:") < position("Examples:"));
        assert!(position("Examples:") < position("Sorts the records"));
        assert!(position("Sorts the records") < position("Arguments:"));
        assert!(position("Arguments:") < position("Commands:"));
        assert!(text.contains("details"), "a word was split:\n{text}");
        assert!(!text.contains("detai ls"), "a word was split:\n{text}");
        for example in WRAPPED.examples {
            assert!(text.contains(example.input), "{text}");
            if width == 80 {
                assert!(text.contains(example.explanation), "{text}");
            }
        }
        for flag in WRAPPED.signature.flags {
            let forms = flag.forms();
            if forms.chars().count() + 2 <= width {
                assert!(text.contains(&forms), "{forms:?} is missing from:\n{text}");
            }
        }
        for line in text.lines() {
            assert!(
                line.chars().count() <= width,
                "{line:?} is wider than {width} columns"
            );
        }
    }
}

/// Help shows every example a specification gives: the line as it is written
/// and what it teaches, at the width a plain document is laid out at.
#[test]
fn help_shows_every_example_a_specification_gives() {
    let text = WRAPPED.help_text_at(DEFAULT_HELP_WIDTH);
    for example in WRAPPED.examples {
        assert!(text.contains(example.input), "{text}");
        assert!(text.contains(example.explanation), "{text}");
    }
    assert!(
        !spec("head", Signature::NONE)
            .help_text()
            .contains("Examples:")
    );
}

#[test]
fn help_sizes_the_option_column_to_its_content_and_stacks_a_long_form() {
    let wide = WRAPPED.help_text_at(80);
    let inline = format!("  -a, --all{}  Include every record", " ".repeat(12));
    assert!(wide.contains(&inline), "{wide}");
    assert!(
        wide.contains(
            "  --a-very-long-option-name-taking-a-value VALUE\n\
             \x20   An option whose form leaves no room beside it"
        ),
        "{wide}"
    );

    let narrow = WRAPPED.help_text_at(30);
    assert!(
        narrow.contains("  -k FIELD, --key FIELD\n    The field to sort by"),
        "{narrow}"
    );
    assert!(narrow.contains("\n    An option whose form\n"), "{narrow}");
}

/// What `--help` prints to something other than a terminal is the plain
/// document's help, which is the rendering at `DEFAULT_HELP_WIDTH`.
#[test]
fn help_for_stdout_is_the_plain_document_away_from_a_terminal() {
    assert!(!crate::is_stdout_a_tty());
    assert_eq!(WRAPPED.help_text_for_stdout(), WRAPPED.help_text());
    assert_eq!(
        WRAPPED.help_text_for_stdout(),
        WRAPPED.help_text_at(DEFAULT_HELP_WIDTH)
    );
}
