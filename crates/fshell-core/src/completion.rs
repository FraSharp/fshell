// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SubcmdCompletion {
    pub parent_subcmds: Vec<String>,
    pub name: String,
    pub desc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct FlagCompletion {
    pub parent_subcmds: Vec<String>,
    pub short: Option<String>,
    pub long: Option<String>,
    pub desc: Option<String>,
    pub choices: Option<Choices>,
}

/// What an operand, or a flag's value, completes to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum Choices {
    /// Words separated by commas or else spaces, or `(EXPR)`, an expression
    /// whose values are the words.
    Words(String),
    /// Paths on disk, of this kind.
    Paths { paths: PathKind },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum PathKind {
    Files,
    Directories,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DynamicProvider {
    pub parent_subcmds: Vec<String>,
    #[serde(alias = "command")]
    pub choices: Choices,
    pub cache_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct CommandCompletion {
    #[serde(default)]
    pub subcommands: Vec<SubcmdCompletion>,
    #[serde(default)]
    pub flags: Vec<FlagCompletion>,
    #[serde(default)]
    pub dynamic_providers: Vec<DynamicProvider>,
}
