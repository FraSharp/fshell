// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The capability commands: values naming a grant, and the session's grants
//! themselves.

use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap, ResourceHandle, Val};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, OptionSyntax, Positional, Signature, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use std::path::PathBuf;
use std::sync::Arc;
use ustr::ustr;

const fn capability(
    name: &'static str,
    summary: &'static str,
    operand: Option<Positional>,
    example: &'static [Example],
) -> CommandSpec {
    CommandSpec {
        name,
        aliases: &[],
        summary,
        description: "Emits a capability value, for `with caps(...)` or a list of grants. \
            Making the value grants nothing by itself.",
        notes: "",
        signature: Signature {
            rest: operand,
            ..Signature::NONE
        },
        examples: example,
        related: &["caps-audit"],
        contract: Contract {
            word_arguments: true,
            ..Contract::NONE
        },
    }
}

const PATH: Positional = Positional {
    name: "PATH",
    kind: ValueKind::Path,
    description: "The file or directory",
    required: true,
};

pub static FS_READ: CommandSpec = capability(
    "fs-read",
    "The capability to read PATH",
    Some(PATH),
    &[Example {
        input: "with caps((fs-read data)) { cat data/report.csv }",
        explanation: "Read under `data` in strict mode.",
    }],
);
pub static FS_WRITE: CommandSpec =
    capability("fs-write", "The capability to write PATH", Some(PATH), &[]);
pub static FS_READWRITE: CommandSpec = capability(
    "fs-readwrite",
    "The capabilities to read and write the file PATH",
    Some(PATH),
    &[],
);
pub static NET_CONNECT: CommandSpec = capability(
    "net-connect",
    "The capability to connect to HOST",
    Some(Positional {
        name: "HOST",
        kind: ValueKind::Text,
        description: "A host, optionally with `:PORT`",
        required: true,
    }),
    &[],
);
pub static NET_ALL: CommandSpec =
    capability("net-all", "The capability to use the network", None, &[]);
pub static ENV_READ: CommandSpec = capability(
    "env-read",
    "The capability to read the variable NAME",
    Some(Positional {
        name: "NAME",
        kind: ValueKind::Text,
        description: "An environment variable",
        required: true,
    }),
    &[],
);
pub static ENV_WRITE: CommandSpec = capability(
    "env-write",
    "The capability to set the variable NAME",
    Some(Positional {
        name: "NAME",
        kind: ValueKind::Text,
        description: "An environment variable",
        required: true,
    }),
    &[],
);
pub static PROCESS_SPAWN: CommandSpec = capability(
    "process-spawn",
    "The capability to start processes",
    None,
    &[],
);

fn emit(tx: PipeSender, handles: Vec<ResourceHandle>) {
    for handle in handles {
        if tx
            .blocking_send(PipelinePayload::Data(Arc::new(Val::Capability(handle))))
            .is_err()
        {
            break;
        }
    }
}

/// A command emitting the capabilities `variant` makes of each PATH.
pub fn path_capability(
    variant: fn(PathBuf) -> ResourceHandle,
) -> impl Fn(Option<PipeStream>, Arguments, &Env, PipeSender, Option<Span>) -> Result<(), Diagnostic>
+ Send
+ Sync
+ 'static {
    move |_input, args, env, tx, _span| {
        let handles = args
            .rest()
            .iter()
            .map(|path| variant(crate::utils::resolve_user_path(&path.to_text(), env)))
            .collect();
        emit(tx, handles);
        Ok(())
    }
}

/// A command emitting the capabilities `variant` makes of each operand.
pub fn text_capability(
    variant: fn(String) -> ResourceHandle,
) -> impl Fn(Option<PipeStream>, Arguments, &Env, PipeSender, Option<Span>) -> Result<(), Diagnostic>
+ Send
+ Sync
+ 'static {
    move |_input, args, _env, tx, _span| {
        emit(
            tx,
            args.rest()
                .iter()
                .map(|word| variant(word.to_text()))
                .collect(),
        );
        Ok(())
    }
}

pub fn fs_readwrite_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let handles = args
        .rest()
        .iter()
        .flat_map(|path| {
            let path = crate::utils::resolve_user_path(&path.to_text(), env);
            [
                ResourceHandle::ReadFile(path.clone()),
                ResourceHandle::WriteFile(path),
            ]
        })
        .collect();
    emit(tx, handles);
    Ok(())
}

pub fn net_all_builtin(
    _input: Option<PipeStream>,
    _args: Arguments,
    _env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    emit(tx, vec![ResourceHandle::NetworkAll]);
    Ok(())
}

pub fn process_spawn_builtin(
    _input: Option<PipeStream>,
    _args: Arguments,
    _env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    emit(tx, vec![ResourceHandle::ProcessSpawn]);
    Ok(())
}

pub static CAPS_AUDIT: CommandSpec = CommandSpec {
    name: "caps-audit",
    aliases: &[],
    summary: "Review and revoke the session's capabilities",
    description: "Without a subcommand, emits the audit log of every capability granted or \
        denied in this session. `list` emits one record per capability held, numbered; \
        `revoke N` revokes the Nth and removes it from the saved grants; `clean` forgets \
        every saved grant and keeps only the working directory and starting processes.",
    notes: "",
    signature: Signature {
        subcommands: &[
            CommandSpec {
                name: "list",
                aliases: &[],
                summary: "One record per capability held",
                description: "Emits `index` and `capability`, sorted by capability.",
                notes: "",
                signature: Signature::NONE,
                examples: &[],
                related: &[],
                contract: Contract::NONE,
            },
            CommandSpec {
                name: "revoke",
                aliases: &[],
                summary: "Revoke a capability by its index",
                description: "Revokes the capability `list` numbers N, here and in the saved \
                    grants.",
                notes: "",
                signature: Signature {
                    positionals: &[Positional {
                        name: "N",
                        kind: ValueKind::Count,
                        description: "The index `caps-audit list` gives it",
                        required: true,
                    }],
                    ..Signature::NONE
                },
                examples: &[],
                related: &[],
                contract: Contract::NONE,
            },
            CommandSpec {
                name: "clean",
                aliases: &[],
                summary: "Forget every saved grant",
                description: "Drops every capability but the working directory and starting \
                    processes, and clears the saved grants.",
                notes: "",
                signature: Signature::NONE,
                examples: &[],
                related: &[],
                contract: Contract::NONE,
            },
        ],
        subcommand_optional: true,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "caps-audit list",
            explanation: "The capabilities held, numbered.",
        },
        Example {
            input: "caps-audit revoke 1",
            explanation: "Revoke the capability `caps-audit list` numbers first.",
        },
    ],
    related: &["strict", "caps-profile"],
    contract: Contract {
        query: true,
        schema: Some(crate::schema::caps_audit_schema),
        ..Contract::NONE
    },
};

fn held(env: &Env) -> Vec<ResourceHandle> {
    let mut handles: Vec<ResourceHandle> = env.caps.caps.read().held.iter().cloned().collect();
    handles.sort_by_key(ResourceHandle::to_string);
    handles
}

pub fn caps_audit_builtin(
    _input: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let send = |value: Val| {
        tx.blocking_send(PipelinePayload::Data(Arc::new(value)))
            .is_ok()
    };
    match args.subcommand().map(|sub| (sub.spec().name, sub)) {
        Some(("list", _)) => {
            for (index, handle) in held(env).into_iter().enumerate() {
                let mut record = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                record.insert(
                    ustr("index"),
                    Val::Int(i64::try_from(index + 1).unwrap_or(i64::MAX)),
                );
                record.insert(ustr("capability"), Val::String(handle.to_string()));
                if !send(Val::Map(record)) {
                    break;
                }
            }
            Ok(())
        }
        Some(("revoke", sub)) => {
            let handles = held(env);
            let index = match sub.operand("N") {
                Some(Val::Int(n)) => usize::try_from(*n).unwrap_or(0),
                _ => 0,
            };
            let Some(handle) = index.checked_sub(1).and_then(|i| handles.get(i)) else {
                return Err(Diagnostic::for_code(
                    ErrorCode::InvalidArgument,
                    format!(
                        "caps-audit revoke: the session holds {} capabilities; N is one of their indexes",
                        handles.len()
                    ),
                )
                .maybe_with_span(span));
            };
            env.caps.caps.write().revoke(handle);
            fshell_capabilities::persisted::remove(handle).map_err(|error| {
                Diagnostic::from_io("caps-audit: could not update saved grants", &error)
            })
        }
        Some(("clean", _)) => {
            let mut caps = env.caps.caps.write();
            if caps.sealed {
                return Err(Diagnostic::for_code(
                    ErrorCode::CapabilityDenied,
                    "caps-audit: a script running under an approved manifest cannot replace its grants",
                )
                .maybe_with_span(span));
            }
            let pwd = env.cwd();
            caps.held.clear();
            caps.grant(ResourceHandle::ReadDir(pwd.clone()));
            caps.grant(ResourceHandle::WriteDir(pwd.clone()));
            caps.grant(ResourceHandle::ReadFile(pwd.clone()));
            caps.grant(ResourceHandle::WriteFile(pwd));
            caps.grant(ResourceHandle::ProcessSpawn);
            drop(caps);
            fshell_capabilities::persisted::clear().map_err(|error| {
                Diagnostic::from_io("caps-audit: could not clear saved grants", &error)
            })
        }
        _ => {
            let logs = env.caps.audit_log.lock().clone();
            for log in logs {
                if !send(Val::String(log)) {
                    break;
                }
            }
            Ok(())
        }
    }
}

pub static STRICT: CommandSpec = CommandSpec {
    name: "strict",
    aliases: &[],
    summary: "Enforce capabilities, for the session or one command",
    description: "`strict on` enforces capabilities for the rest of the session, holding only \
        the grants saved or given by `with caps`; `strict off` stops. `strict COMMAND ARG...` \
        runs one command under enforcement. A script running under an approved manifest \
        cannot turn it off.",
    notes: "",
    signature: Signature {
        subcommands: &[
            CommandSpec {
                name: "on",
                aliases: &[],
                summary: "Enforce capabilities from now on",
                description: "Enforce capabilities from now on.",
                notes: "",
                signature: Signature::NONE,
                examples: &[],
                related: &[],
                contract: Contract::NONE,
            },
            CommandSpec {
                name: "off",
                aliases: &[],
                summary: "Stop enforcing capabilities",
                description: "Stop enforcing capabilities.",
                notes: "",
                signature: Signature::NONE,
                examples: &[],
                related: &[],
                contract: Contract::NONE,
            },
        ],
        positionals: &[Positional {
            name: "COMMAND",
            kind: ValueKind::Text,
            description: "A command to run under enforcement",
            required: false,
        }],
        rest: Some(Positional {
            name: "ARG",
            kind: ValueKind::Any,
            description: "An argument for COMMAND",
            required: false,
        }),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "strict curl example.com",
            explanation: "Run curl holding only the saved grants.",
        },
        Example {
            input: "strict on",
            explanation: "Enforce capabilities for the rest of the session.",
        },
    ],
    related: &["caps-audit", "sandbox"],
    contract: Contract::NONE,
};

pub async fn strict_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    match args.subcommand().map(|sub| sub.spec().name) {
        Some("on") => {
            env.caps.caps.write().strict_mode = true;
            return Ok(());
        }
        Some(_) => {
            let mut caps = env.caps.caps.write();
            if caps.sealed {
                return Err(Diagnostic::for_code(
                    ErrorCode::CapabilityDenied,
                    "strict: a script running under an approved manifest cannot leave strict mode",
                )
                .maybe_with_span(span));
            }
            caps.strict_mode = false;
            return Ok(());
        }
        None => {}
    }
    let Some(name) = args.operand("COMMAND").map(Val::to_text) else {
        return Err(Diagnostic::for_code(
            ErrorCode::MissingArgument,
            "strict: give `on`, `off`, or the COMMAND to run under enforcement",
        )
        .maybe_with_span(span));
    };
    let cmd_args = env.builtin_arguments(&name, args.rest().to_vec());

    env.caps
        .strict_mode_temp_count
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);

    let result = if let Some(handler) = env.get_async_builtin(&name) {
        handler(in_rx, cmd_args, env.clone(), tx, span).await
    } else if let Some(handler) = env.get_builtin(&name) {
        let handler_env = env.clone();
        tokio::task::spawn_blocking(move || handler(in_rx, cmd_args, &handler_env, tx, span))
            .await
            .map_err(|error| {
                Diagnostic::for_code(
                    ErrorCode::CommandFailed,
                    format!("strict builtin failed: {error}"),
                )
            })?
    } else if let Some(fallback) = env.get_async_fallback_handler() {
        fallback(&name, cmd_args, in_rx, env.clone(), tx, false, span).await
    } else if let Some(fallback) = env.get_fallback_handler() {
        let handler_env = env.clone();
        tokio::task::spawn_blocking(move || {
            fallback(&name, cmd_args, in_rx, &handler_env, tx, false, span)
        })
        .await
        .map_err(|error| {
            Diagnostic::for_code(
                ErrorCode::CommandFailed,
                format!("strict fallback failed: {error}"),
            )
        })?
    } else {
        Err(fshell_engine::command_not_found(&name, &env, span))
    };

    env.caps
        .strict_mode_temp_count
        .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);

    result
}
