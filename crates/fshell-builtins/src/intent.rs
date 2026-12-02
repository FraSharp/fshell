// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The `intent` builtin — the non-invasive integration point for the semantic layer.
//!
//! It consumes a *structured* [`Intent`] (the shape a small function-calling model emits)
//! and validates, renders and optionally executes it through fshell's ordinary machinery.
//! There is deliberately no `execute_shell(string)` entry point here: the only input is a
//! typed semantic action.

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Signature,
    Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream, PipelinePayload};
use fshell_semantic::{
    Action, Intent, IntentMode, Platform, RiskLevel, ShellTarget, all_specs, lower_fsh,
    lower_posix, render_clarification, render_fsh, render_info, render_posix, render_risk,
    tools_json, validate_intent,
};
use std::io::IsTerminal;
use std::io::Write;
use std::sync::Arc;

const TARGETS: &[Choice] = &[
    Choice {
        value: "fsh",
        aliases: &[],
        description: "Render and run it as an fsh pipeline",
    },
    Choice {
        value: "posix",
        aliases: &["sh", "bash"],
        description: "Render and run it as a POSIX command",
    },
];

pub static INTENT: CommandSpec = CommandSpec {
    name: "intent",
    aliases: &[],
    summary: "Run a structured semantic action",
    description: "Validates an Intent, the typed action a function-calling model emits, and \
        prints the plan it lowers to; `--run` executes it, asking first when it is risky. \
        The Intent is JSON given with `--json`, read from `--file`, given as operands, or \
        read from the input. There is no way to hand it a command line: it only accepts a \
        typed action. See `docs/SEMANTIC.md`.",
    notes: "",
    signature: Signature {
        flags: &[
            Flag {
                id: "json",
                short: None,
                long: Some("json"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "JSON",
                    kind: ValueKind::Text,
                }),
                description: "The Intent",
            },
            Flag {
                id: "file",
                short: None,
                long: Some("file"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "PATH",
                    kind: ValueKind::Path,
                }),
                description: "Read the Intent from PATH",
            },
            Flag {
                id: "target",
                short: None,
                long: Some("target"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "TARGET",
                    kind: ValueKind::Choice(TARGETS),
                }),
                description: "What it lowers to; fsh unless given",
            },
            Flag::switch(
                "run",
                None,
                Some("run"),
                "Execute it instead of printing the plan",
            ),
            Flag::switch(
                "explain",
                None,
                Some("explain"),
                "Print both renderings and never execute",
            ),
            Flag::switch("risk", None, Some("risk"), "Print only its risk"),
            Flag::switch(
                "actions",
                None,
                Some("actions"),
                "List the supported actions",
            ),
            Flag::switch(
                "schema",
                None,
                Some("schema"),
                "Print the tool schemas a model is given",
            ),
            Flag::switch("pretty", None, Some("pretty"), "Indent the `--schema` JSON"),
        ],
        rest: Some(Positional {
            name: "JSON",
            kind: ValueKind::Text,
            description: "The Intent, when `--json` and `--file` are not given",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "intent --json '{\"kind\":\"memory_info\"}' --run",
            explanation: "Report memory use.",
        },
        Example {
            input: "intent --file plan.json --target posix",
            explanation: "Print the POSIX command the plan lowers to.",
        },
    ],
    related: &["help"],
    contract: Contract::NONE,
};

struct Options {
    json: Option<String>,
    file: Option<String>,
    target: ShellTarget,
    run: bool,
    explain: bool,
    risk_only: bool,
    actions: bool,
    schema: bool,
    pretty: bool,
}

pub fn intent_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let operands: Vec<String> = args.rest().iter().map(Val::to_text).collect();
    let options = Options {
        json: args
            .text("json")
            .map(str::to_string)
            .or_else(|| (!operands.is_empty()).then(|| operands.join(" "))),
        file: args.text("file").map(str::to_string),
        target: match args.text("target") {
            Some("posix") => ShellTarget::Posix,
            _ => ShellTarget::Fsh,
        },
        run: args.flag("run"),
        explain: args.flag("explain"),
        risk_only: args.flag("risk"),
        actions: args.flag("actions"),
        schema: args.flag("schema"),
        pretty: args.flag("pretty"),
    };
    if options.actions {
        send_string(&tx, actions_text());
        return Ok(());
    }
    if options.schema {
        let value = tools_json();
        let text = if options.pretty {
            serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string())
        } else {
            value.to_string()
        };
        send_string(&tx, text);
        return Ok(());
    }

    let json = if let Some(path) = &options.file {
        std::fs::read_to_string(path).map_err(|error| {
            Diagnostic::for_code(
                ErrorCode::IoError,
                format!("intent: cannot read '{path}': {error}"),
            )
        })?
    } else if let Some(json) = &options.json {
        json.clone()
    } else {
        collect_stream(in_rx)
    };

    process(&json, &options, env, &tx)
}

fn collect_stream(in_rx: Option<PipeStream>) -> String {
    let Some(mut rx) = in_rx else {
        return String::new();
    };
    let handle = tokio::runtime::Handle::current();
    tokio::task::block_in_place(move || {
        handle.block_on(async move {
            let mut buffer = String::new();
            while let Some(payload) = rx.recv().await {
                match payload {
                    PipelinePayload::Data(value) => {
                        buffer.push_str(&value.to_text());
                        buffer.push('\n');
                    }
                    PipelinePayload::Bytes(bytes) => {
                        buffer.push_str(&String::from_utf8_lossy(&bytes));
                    }
                    PipelinePayload::Control(_) => {}
                }
            }
            buffer
        })
    })
}

fn process(json: &str, options: &Options, env: &Env, tx: &PipeSender) -> Result<(), Diagnostic> {
    let json = json.trim();
    if json.is_empty() {
        return Err(Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            "intent: no Intent supplied (use --json, --file, or pipe one in)",
        ));
    }

    let intent = parse_intent(json)?;
    let platform = Platform::detect();
    let issues = validate_intent(&intent);

    match intent.mode {
        IntentMode::Inform => {
            let text = intent
                .info
                .as_ref()
                .and_then(render_info)
                .unwrap_or_else(|| {
                    "I cannot answer that deterministically; this build has no language model attached yet."
                        .to_string()
                });
            send_string(tx, text);
            Ok(())
        }
        IntentMode::Unsupported => {
            send_string(
                tx,
                "I could not map that request to a supported operation.".to_string(),
            );
            Ok(())
        }
        IntentMode::Perform | IntentMode::Explain => {
            let Some(action) = intent.action.as_ref() else {
                return Err(Diagnostic::for_code(
                    ErrorCode::InvalidArgument,
                    "intent: a perform/explain request needs an action",
                ));
            };

            if options.risk_only {
                send_string(tx, render_risk(action));
                return Ok(());
            }

            if !issues.is_empty() {
                send_string(tx, render_clarification(&intent));
                if options.run {
                    return Err(Diagnostic::for_code(
                        ErrorCode::InvalidArgument,
                        "intent: cannot run an incomplete action; information is missing",
                    ));
                }
                return Ok(());
            }

            let explain_only = options.explain || intent.mode == IntentMode::Explain;
            if explain_only || !options.run {
                send_string(tx, plan_text(action, &platform, options.target));
                return Ok(());
            }

            // `--run`: apply the structural risk gate before touching the shell.
            let risk = action.risk();
            if risk != RiskLevel::Safe && !confirm(action.kind(), risk, env) {
                send_string(
                    tx,
                    format!("intent: cancelled ({} was not confirmed)", action.kind()),
                );
                return Ok(());
            }

            env.log_audit(format!(
                "intent RUN {} (risk: {})",
                action.kind(),
                risk.label()
            ));
            execute(action, &platform, options.target, env, tx)
        }
    }
}

fn parse_intent(json: &str) -> Result<Intent, Diagnostic> {
    // Accept either a full Intent envelope or a bare Action. The envelope is detected by
    // the presence of an `action`/`mode`/`info` key; a bare action by its `kind` tag.
    let value: serde_json::Value = serde_json::from_str(json).map_err(|error| {
        Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            format!("intent: invalid JSON: {error}"),
        )
    })?;
    let is_envelope =
        value.get("action").is_some() || value.get("mode").is_some() || value.get("info").is_some();
    if is_envelope {
        serde_json::from_value(value).map_err(|error| {
            Diagnostic::for_code(
                ErrorCode::InvalidArgument,
                format!("intent: invalid Intent: {error}"),
            )
        })
    } else if value.get("kind").is_some() {
        let action: Action = serde_json::from_value(value).map_err(|error| {
            Diagnostic::for_code(
                ErrorCode::InvalidArgument,
                format!("intent: invalid Action: {error}"),
            )
        })?;
        Ok(Intent::perform(action))
    } else {
        Err(Diagnostic::for_code(
            ErrorCode::InvalidArgument,
            "intent: JSON must be an Intent (with an action) or an Action (with a kind)",
        ))
    }
}

/// Execute a validated action, blocking until completion so results stream into `tx`.
fn execute(
    action: &Action,
    platform: &Platform,
    target: ShellTarget,
    env: &Env,
    tx: &PipeSender,
) -> Result<(), Diagnostic> {
    let handle = tokio::runtime::Handle::current();
    match target {
        ShellTarget::Fsh => {
            let pipeline =
                lower_fsh(action, platform).map_err(|e| Diagnostic::from(e.to_string()))?;
            let env = env.clone();
            // Drain the pipeline to completion and forward every payload: some builtins
            // (e.g. `ff`, `ps`) spawn their producer, so the stream only closes once that
            // producer has finished.
            let mut stream = fshell_engine::spawn_pipeline_stream(&pipeline, &env);
            let tx = tx.clone();
            tokio::task::block_in_place(move || {
                handle.block_on(async move {
                    while let Some(payload) = stream.recv().await {
                        if tx.send(payload).await.is_err() {
                            break;
                        }
                    }
                })
            });
            Ok(())
        }
        ShellTarget::Posix => {
            let script =
                lower_posix(action, platform).map_err(|e| Diagnostic::from(e.to_string()))?;
            let handler = fshell_engine::posix_handler().ok_or_else(|| {
                Diagnostic::from("intent: the POSIX handler is not registered in this build")
            })?;
            let env = env.clone();
            let result = tokio::task::block_in_place(move || {
                handle.block_on(handler(
                    std::sync::Arc::new(fshell_core::span::SourceFile::internal(script)),
                    Vec::new(),
                    env,
                    true,
                ))
            })
            .map_err(|e| Diagnostic::from(e.to_string()))?;
            if let (_, Some(bytes)) = result {
                // Emit the captured output one line per record so downstream stages
                // (`count`, `grep`, ...) compose the same way as on the fsh target.
                let text = String::from_utf8_lossy(&bytes);
                for line in text.lines() {
                    send_string(tx, line.to_string());
                }
            }
            Ok(())
        }
    }
}

fn plan_text(action: &Action, platform: &Platform, target: ShellTarget) -> String {
    let mut lines = vec![render_risk(action)];
    let caps: Vec<String> = action
        .required_caps()
        .into_iter()
        .map(|handle| format!("{handle:?}"))
        .collect();
    if !caps.is_empty() {
        lines.push(format!("capabilities: {}", caps.join(", ")));
    }
    lines.push(format!(
        "fsh:   {}",
        render_fsh(action, platform).unwrap_or_else(|e| format!("<unavailable: {e}>"))
    ));
    lines.push(format!(
        "posix: {}",
        render_posix(action, platform).unwrap_or_else(|e| format!("<unavailable: {e}>"))
    ));
    lines.push(format!(
        "(target: {}, re-run with --run to execute)",
        target.label()
    ));
    lines.join("\n")
}

fn confirm(kind: &str, risk: RiskLevel, env: &Env) -> bool {
    if !std::io::stdin().is_terminal() {
        env.log_audit(format!(
            "intent DENIED {} (non-interactive {} action)",
            kind,
            risk.label()
        ));
        return false;
    }
    println!("\u{26A0}  '{kind}' is a {} operation.", risk.label());
    // An answer is a line, so it needs the terminal's own discipline even
    // while the session holds it raw for the line editor.
    let Ok(_cooked) = fshell_engine::cook_terminal_for_reading() else {
        env.log_audit(format!(
            "intent DENIED {kind} (the terminal could not be prepared)"
        ));
        return false;
    };
    print!("Run it? [y/N] ");
    let _ = std::io::stdout().flush();
    let mut input = String::new();
    let confirmed =
        std::io::stdin().read_line(&mut input).is_ok() && input.trim().eq_ignore_ascii_case("y");
    env.log_audit(format!(
        "intent {} {}",
        if confirmed { "CONFIRMED" } else { "DENIED" },
        kind
    ));
    confirmed
}

fn actions_text() -> String {
    let mut text = String::from("Supported semantic actions:\n");
    for spec in all_specs() {
        let required = if spec.required.is_empty() {
            String::new()
        } else {
            format!(" (requires: {})", spec.required.join(", "))
        };
        text.push_str(&format!(
            "  {:<20} [{}] {}{}\n",
            spec.kind,
            spec.base_risk.label(),
            spec.summary,
            required
        ));
    }
    text
}

fn send_string(tx: &PipeSender, text: String) {
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(text))));
}
