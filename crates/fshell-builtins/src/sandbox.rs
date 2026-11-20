// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `sandbox` and `unsafe`: run one external command with the confinement
//! asked for, whatever the configured policy is.

use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, OptionSyntax, Positional,
    Signature, Value, ValueKind,
};
use fshell_engine::{Env, PipeSender, PipeStream};
use fshell_sandbox::{SandboxMode, SandboxProfile};
use std::sync::Arc;

const COMMAND: Positional = Positional {
    name: "COMMAND",
    kind: ValueKind::Text,
    description: "The external command to run",
    required: true,
};

const ARG: Positional = Positional {
    name: "ARG",
    kind: ValueKind::Any,
    description: "An argument for COMMAND",
    required: false,
};

const fn mode(
    value: &'static str,
    long: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
) -> Flag {
    Flag {
        id: "mode",
        short: None,
        long: Some(long),
        aliases,
        value: FlagValue::Set(value),
        description,
    }
}

const fn path(id: &'static str, long: &'static str, description: &'static str) -> Flag {
    Flag {
        id,
        short: None,
        long: Some(long),
        aliases: &[],
        value: FlagValue::Required(Value {
            name: "PATH",
            kind: ValueKind::Path,
        }),
        description,
    }
}

pub static SANDBOX: CommandSpec = CommandSpec {
    name: "sandbox",
    aliases: &[],
    summary: "Run an external command confined by the kernel",
    description: "Runs COMMAND under Landlock on Linux or a Seatbelt profile on macOS, with \
        the confinement its options give, whatever `sandbox_mode` says. By default system \
        directories and sensitive files are read-only and the network is open; `--isolated` \
        closes the network too. Where the kernel offers no sandbox the command is refused.",
    signature: Signature {
        flags: &[
            mode(
                "read-only-system",
                "read-only-system",
                &["deny-all"],
                "Writes outside the working directory and temporary paths are refused (the default)",
            ),
            mode(
                "isolated",
                "isolated",
                &["no-net"],
                "The same, and no network",
            ),
            mode(
                "monitor",
                "monitor",
                &[],
                "Print the profile, then run read-only-system",
            ),
            mode("prompt", "prompt", &[], "The same as read-only-system"),
            mode("off", "allow-all", &["off"], "No confinement"),
            path("allow", "allow-path", "Also allow writes under PATH"),
            path("deny", "deny-path", "Refuse writes under PATH"),
        ],
        positionals: &[COMMAND],
        rest: Some(ARG),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "sandbox ./install.sh",
            explanation: "Run a script that cannot touch system directories.",
        },
        Example {
            input: "sandbox --isolated --allow-path build make",
            explanation: "Build with no network, writing only under `build` too.",
        },
    ],
    related: &["unsafe", "strict"],
    contract: Contract::NONE,
};

pub static UNSAFE: CommandSpec = CommandSpec {
    name: "unsafe",
    aliases: &[],
    summary: "Run an external command unconfined",
    description: "Runs COMMAND with no kernel confinement, even when `sandbox_mode` or \
        `sandbox_all` would confine it. The destructive-command guard still applies.",
    signature: Signature {
        positionals: &[COMMAND],
        rest: Some(ARG),
        options: OptionSyntax::Leading,
        ..Signature::NONE
    },
    examples: &[Example {
        input: "unsafe ./setup.sh",
        explanation: "Run a script outside the configured sandbox.",
    }],
    related: &["sandbox"],
    contract: Contract::NONE,
};

pub async fn sandbox_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let mut profile = SandboxProfile::new(match args.text("mode") {
        Some("isolated") => SandboxMode::Isolated,
        Some("monitor") => SandboxMode::Monitor,
        Some("prompt") => SandboxMode::Prompt,
        Some("off") => SandboxMode::Off,
        _ => SandboxMode::ReadOnlySystem,
    });
    let paths = |id: &str| {
        args.values(id)
            .iter()
            .map(|path| crate::utils::resolve_user_path(&path.to_text(), &env))
            .collect::<Vec<_>>()
    };
    profile.allow_write_paths = paths("allow");
    profile.deny_write_paths = paths("deny");
    let name = args
        .operand("COMMAND")
        .map(Val::to_text)
        .unwrap_or_default();
    confined(&name, args.rest().to_vec(), profile, in_rx, env, tx, span).await
}

pub async fn unsafe_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let name = args
        .operand("COMMAND")
        .map(Val::to_text)
        .unwrap_or_default();
    let profile = SandboxProfile::new(SandboxMode::Off);
    confined(&name, args.rest().to_vec(), profile, in_rx, env, tx, span).await
}

async fn confined(
    name: &str,
    args: Vec<Val>,
    profile: SandboxProfile,
    input: Option<PipeStream>,
    mut env: Env,
    output: PipeSender,
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    env.confinement = Some(Arc::new(profile));
    crate::external::launch(name, args, input, env, output, span).await
}
