// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `fsh`'s own command line, declared and parsed as a builtin's is.

use fshell_core::Val;
use fshell_engine::command::{
    Choice, CommandSpec, Contract, Example, Flag, FlagValue, Invocation, OptionSyntax, Positional,
    Signature, Value, ValueKind,
};
use std::ffi::OsString;

const ERROR_FORMATS: &[Choice] = &[
    Choice {
        value: "auto",
        aliases: &[],
        description: "Human on a terminal, compact elsewhere",
    },
    Choice {
        value: "human",
        aliases: &["graphical"],
        description: "Framed diagnostics with source excerpts",
    },
    Choice {
        value: "compact",
        aliases: &[],
        description: "One line per diagnostic",
    },
    Choice {
        value: "explain",
        aliases: &[],
        description: "The code's metadata and this occurrence",
    },
    Choice {
        value: "json",
        aliases: &[],
        description: "One JSON object per diagnostic",
    },
    Choice {
        value: "posix",
        aliases: &[],
        description: "POSIX shell text without a code or frame",
    },
];

const SUGGESTION_MODES: &[Choice] = &[
    Choice {
        value: "blocking",
        aliases: &[],
        description: "Wait for confirmation before running the correction",
    },
    Choice {
        value: "deferred",
        aliases: &[],
        description: "Report the correction, and offer `e` to edit it at the interactive line editor",
    },
];

pub static FSH: CommandSpec = CommandSpec {
    name: "fsh",
    aliases: &[],
    summary: "A structured data shell with typed pipelines and capability-based security",
    description: "fsh replaces fragile text pipelines with structured data flows: every \
        value carries its type through the pipeline, from integers and maps to dates and \
        object graphs. Capability-based security means commands only access what you \
        explicitly grant; `--strict` starts with no default permissions.\n\n\
        With no SCRIPT and no `-c`, fsh starts an interactive shell. Everything after \
        SCRIPT is the script's: its arguments are `$1`, `$2` and `$@`.\n\n\
        For builtins, try `help <name>` or `fsh help <name>`. For the language \
        reference, `man fsh` or docs/LANGUAGE.md. For migration from bash/zsh/fish, \
        docs/MIGRATION.md.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag {
                id: "command",
                short: Some('c'),
                long: Some("command"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "COMMAND",
                    kind: ValueKind::Text,
                }),
                description: "Run COMMAND and exit; SCRIPT then names it ($0)",
            },
            Flag::switch(
                "strict",
                Some('s'),
                Some("strict"),
                "Deny all access unless granted with `with caps(...)`",
            ),
            Flag {
                id: "error-format",
                short: None,
                long: Some("error-format"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FORMAT",
                    kind: ValueKind::Choice(ERROR_FORMATS),
                }),
                description: "How errors are written",
            },
            Flag::switch(
                "no-color",
                None,
                Some("no-color"),
                "Write errors without colour",
            ),
            Flag::switch(
                "ascii",
                None,
                Some("ascii"),
                "Draw diagnostic frames with ASCII",
            ),
            Flag::switch(
                "no-dym",
                None,
                Some("no-dym"),
                "Never suggest a command for a mistyped one",
            ),
            Flag {
                id: "suggestion-mode",
                short: None,
                long: Some("suggestion-mode"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "MODE",
                    kind: ValueKind::Choice(SUGGESTION_MODES),
                }),
                description: "When a suggestion for a mistyped command is shown",
            },
            Flag {
                id: "explain",
                short: None,
                long: Some("explain"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "CODE",
                    kind: ValueKind::Text,
                }),
                description: "Explain an error code and exit, without running anything",
            },
            Flag {
                id: "resume",
                short: Some('r'),
                long: Some("resume"),
                aliases: &[],
                value: FlagValue::Optional {
                    value: Value {
                        name: "ID",
                        kind: ValueKind::Text,
                    },
                    bare: "ask",
                },
                description: "Resume the saved session ID, or pick one when none is given",
            },
            Flag::switch("login", Some('l'), Some("login"), "Run as a login shell"),
            Flag::switch(
                "interactive",
                Some('i'),
                Some("interactive"),
                "Read the interactive startup files even for `-c` or a script",
            ),
            Flag::switch(
                "posix",
                None,
                Some("posix"),
                "Run every program with the POSIX engine",
            ),
            Flag::switch(
                "native",
                None,
                Some("native"),
                "Run every program with the native engine, never the POSIX one",
            ),
            Flag::switch("help", Some('h'), Some("help"), "Show this help"),
            Flag::switch("version", Some('V'), Some("version"), "Show the version"),
        ],
        positionals: &[Positional {
            name: "SCRIPT",
            kind: ValueKind::Path,
            description: "An fsh or POSIX script to run",
            required: false,
        }],
        rest: Some(Positional {
            name: "ARG",
            kind: ValueKind::Text,
            description: "The script's arguments",
            required: false,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "fsh -c 'ls | filter size > 1M'",
            explanation: "Run one pipeline and exit.",
        },
        Example {
            input: "fsh deploy.fsh staging",
            explanation: "Run a script with `$1` set to `staging`.",
        },
    ],
    related: &["help"],
    contract: Contract::NONE,
};

/// What `fsh` was asked to do.
#[derive(Debug, Default)]
pub struct Cli {
    pub script: Option<String>,
    pub args: Vec<String>,
    pub command: Option<String>,
    pub strict: bool,
    pub handoff: Option<String>,
    pub child: Option<String>,
    pub error_format: Option<fshell_render::RenderFormat>,
    pub no_color: bool,
    pub ascii: bool,
    pub no_dym: bool,
    pub suggestion_mode: Option<fshell_engine::SuggestionMode>,
    pub explain: Option<String>,
    pub resume: Option<String>,
    pub login: bool,
    pub interactive: bool,
    pub posix: bool,
    pub native: bool,
}

/// How parsing the command line ended other than with something to run.
pub enum Exit {
    /// Print this to standard output and succeed (`--help`, `--version`).
    Print(String),
    /// Print this to standard error and fail with a usage error.
    Usage(String),
}

impl Cli {
    /// Read the arguments after the program name.
    ///
    /// `--handoff PATH` and `--child PATH` are not options a user writes but
    /// the whole command line one fsh gives another: `reload --full` restoring
    /// a session, or a subshell or background job.
    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Self, Exit> {
        let arguments = arguments
            .into_iter()
            .map(|argument| {
                argument.into_string().map_err(|argument| {
                    Exit::Usage(format!(
                        "fsh: invalid UTF-8 in argument '{}'",
                        argument.to_string_lossy()
                    ))
                })
            })
            .collect::<Result<Vec<String>, Exit>>()?;
        if let [entry, path] = arguments.as_slice() {
            match entry.as_str() {
                "--handoff" => {
                    return Ok(Self {
                        handoff: Some(path.clone()),
                        ..Self::default()
                    });
                }
                "--child" => {
                    return Ok(Self {
                        child: Some(path.clone()),
                        ..Self::default()
                    });
                }
                _ => {}
            }
        }
        let values: Vec<Val> = arguments.into_iter().map(Val::String).collect();
        let parsed = match FSH.parse(&values) {
            Ok(Invocation::Run(parsed)) => parsed,
            Ok(Invocation::Help(spec)) => return Err(Exit::Print(spec.help_text_for_stdout())),
            Err(error) => {
                let shell_error = fshell_core::Diagnostic::from(error);
                let mut message = shell_error.message().to_string();
                if let Some(suggestion) = shell_error.suggestions().first() {
                    message.push_str(&format!("\ndid you mean `{suggestion}`?"));
                }
                message.push_str(&format!(
                    "\nusage: {}\nTry `fsh --help` for more information.",
                    FSH.synopsis()
                ));
                return Err(Exit::Usage(message));
            }
        };
        if parsed.flag("help") {
            return Err(Exit::Print(FSH.help_text_for_stdout()));
        }
        if parsed.flag("version") {
            return Err(Exit::Print(format!("fsh {}\n", env!("FSH_FULL_VERSION"))));
        }
        let text = |id: &str| parsed.text(id).map(str::to_owned);
        let explain = text("explain");
        if explain.is_some()
            && (parsed.operand("SCRIPT").is_some()
                || parsed.text("command").is_some()
                || !parsed.rest().is_empty())
        {
            return Err(Exit::Usage(
                "fsh: --explain explains a code and runs nothing; drop -c and SCRIPT".into(),
            ));
        }
        Ok(Self {
            script: parsed.operand("SCRIPT").map(Val::to_text),
            args: parsed.rest().iter().map(Val::to_text).collect(),
            command: text("command"),
            strict: parsed.flag("strict"),
            handoff: None,
            child: None,
            error_format: parsed
                .text("error-format")
                .and_then(fshell_render::RenderFormat::from_name),
            no_color: parsed.flag("no-color"),
            ascii: parsed.flag("ascii"),
            no_dym: parsed.flag("no-dym"),
            suggestion_mode: parsed.text("suggestion-mode").map(|mode| match mode {
                "blocking" => fshell_engine::SuggestionMode::Blocking,
                _ => fshell_engine::SuggestionMode::Deferred,
            }),
            explain,
            resume: text("resume"),
            login: parsed.flag("login"),
            interactive: parsed.flag("interactive"),
            posix: parsed.flag("posix"),
            native: parsed.flag("native"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Option<Cli> {
        Cli::parse(arguments.iter().map(OsString::from)).ok()
    }

    #[test]
    fn the_spec_has_no_problems() {
        assert_eq!(FSH.problems(), Vec::<String>::new());
    }

    #[test]
    fn rendering_options_become_their_settings() {
        for (format, expected) in [
            ("graphical", fshell_render::RenderFormat::Human),
            ("human", fshell_render::RenderFormat::Human),
            ("compact", fshell_render::RenderFormat::Compact),
            ("explain", fshell_render::RenderFormat::Explain),
            ("json", fshell_render::RenderFormat::Json),
            ("posix", fshell_render::RenderFormat::Posix),
        ] {
            let cli = parse(&["--error-format", format, "-c", "true"]).expect("valid format");
            assert_eq!(cli.error_format, Some(expected));
        }
        for (mode, expected) in [
            ("blocking", fshell_engine::SuggestionMode::Blocking),
            ("deferred", fshell_engine::SuggestionMode::Deferred),
        ] {
            let cli = parse(&["--suggestion-mode", mode]).expect("valid mode");
            assert_eq!(cli.suggestion_mode, Some(expected));
        }
    }

    #[test]
    fn explain_takes_a_code_and_runs_nothing_else() {
        assert_eq!(
            parse(&["--explain", "FSH-TYPE-001"]).and_then(|cli| cli.explain),
            Some("FSH-TYPE-001".into())
        );
        assert!(parse(&["--explain", "FSH-TYPE-001", "-c", "true"]).is_none());
        assert!(parse(&["--explain", "FSH-TYPE-001", "build.fsh"]).is_none());
        assert!(parse(&["--explain", "FSH-TYPE-001", "--", "extra"]).is_none());
    }

    #[test]
    fn resume_takes_an_attached_id_or_asks() {
        assert_eq!(
            parse(&["-r"]).and_then(|cli| cli.resume),
            Some("ask".into())
        );
        assert_eq!(
            parse(&["--resume=abc"]).and_then(|cli| cli.resume),
            Some("abc".into())
        );
        assert_eq!(parse(&[]).and_then(|cli| cli.resume), None);
    }

    /// The internal entry points are whole command lines, never options a
    /// user's command line can carry.
    #[test]
    fn handoff_and_child_are_whole_command_lines() {
        let child = parse(&["--child", "/run/h"]).expect("child entry");
        assert_eq!(child.child.as_deref(), Some("/run/h"));
        assert_eq!(child.script, None);
        let handoff = parse(&["--handoff", "/run/h"]).expect("handoff entry");
        assert_eq!(handoff.handoff.as_deref(), Some("/run/h"));
        assert!(parse(&["--native", "--child", "/run/h"]).is_none());
        assert!(parse(&["--handoff"]).is_none());
    }
}
