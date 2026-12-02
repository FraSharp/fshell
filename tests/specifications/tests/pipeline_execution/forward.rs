// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A test stage that forwards each payload unchanged.

use fshell_engine::{Env, PipelinePayload};

/// A stage that forwards whatever arrives, both representations included.
static FORWARD: fshell_engine::command::CommandSpec = fshell_engine::command::CommandSpec {
    name: "forward-stage",
    aliases: &[],
    summary: "Forward the pipeline unchanged",
    description: "Test stage.",
    notes: "",
    signature: fshell_engine::command::Signature::NONE,
    examples: &[],
    related: &[],
    contract: fshell_engine::command::Contract {
        input: fshell_engine::InputPreference::Either,
        ..fshell_engine::command::Contract::NONE
    },
};

pub(super) fn register_forward(env: &Env) {
    env.register_async_command(&FORWARD, |input, _, _, tx, _| async move {
        let mut input = input.expect("inter-stage input");
        while let Some(payload) = input.recv().await {
            assert!(
                !matches!(payload, PipelinePayload::Control(_)),
                "control payloads must bypass data consumers"
            );
            tx.send(payload).await.expect("forward output open");
        }
        Ok(())
    });
}
