// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The configured level of advisory codes.
//!
//! Only a code whose default class is advisory may be configured: an engine
//! failure or a command failure is not something a setting may silence or
//! soften. A configuration that names another code is rejected when it is
//! applied, so this type only ever holds valid entries.

use super::index::{ALL, Code};
use super::model::PolicyLevel;
use crate::Val;
use crate::val::FxIndexMap;
use fshell_hash::FxBuildHasher;
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use ustr::{Ustr, ustr};

/// Every advisory code whose level a setting changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ErrorPolicy(FxIndexMap<Ustr, PolicyLevel>);

impl ErrorPolicy {
    /// The configured level of `code`, if it has one.
    pub fn level(&self, code: Code) -> Option<PolicyLevel> {
        self.0.get(&ustr(code.code_str())).copied()
    }

    /// Configure `code`, refusing one that policy cannot govern.
    pub fn set(&mut self, code: Code, level: PolicyLevel) -> Result<(), String> {
        if !code.is_advisory() {
            return Err(format!(
                "{} is {}: only advisory codes can be configured",
                code.code_str(),
                match code.info().default_class {
                    super::model::FailureClass::Engine => "an engine failure",
                    super::model::FailureClass::Command { .. } => "a command failure",
                    super::model::FailureClass::Advisory => "advisory",
                }
            ));
        }
        self.0.insert(ustr(code.code_str()), level);
        Ok(())
    }

    /// Configured entries, in code order.
    pub fn entries(&self) -> Vec<(Code, PolicyLevel)> {
        let mut entries: Vec<(Code, PolicyLevel)> = ALL
            .iter()
            .filter_map(|code| self.level(*code).map(|level| (*code, level)))
            .collect();
        entries.sort_by_key(|(code, _)| code.code_str());
        entries
    }

    /// The record shape `config list` and `settings.toml` use.
    pub fn to_val(&self) -> Val {
        let mut map = FxIndexMap::with_hasher(FxBuildHasher::default());
        for (code, level) in self.entries() {
            map.insert(ustr(code.code_str()), Val::String(level.as_str().into()));
        }
        Val::Map(map)
    }

    /// Read a record of code to level, accepting a code's name or an alias and
    /// storing its canonical id.
    pub fn from_val(value: &Val) -> Result<Self, String> {
        let Val::Map(entries) = value else {
            return Err(format!(
                "error_policy takes a record of code to level, not {}",
                value.type_name()
            ));
        };
        let mut policy = Self::default();
        for (spelled, level) in entries {
            let code =
                Code::from_str(spelled.as_str()).map_err(
                    |_| match super::index::RetiredCode::find(spelled.as_str()) {
                        Some(retired) => format!(
                            "{} is retired: {}",
                            retired.id,
                            retired.replacement.map_or_else(
                                || "it has no replacement".to_string(),
                                |code| format!("use {}", code.code_str()),
                            )
                        ),
                        None => format!("unknown error code '{spelled}'"),
                    },
                )?;
            let Val::String(level) = level else {
                return Err(format!(
                    "the level for {} is text, not {}",
                    code.code_str(),
                    level.type_name()
                ));
            };
            let level = PolicyLevel::from_str(level)
                .map_err(|error| format!("the level for {}: {error}", code.code_str()))?;
            policy.set(code, level)?;
        }
        Ok(policy)
    }
}

/// Where the effective level of a code comes from.
///
/// `()` looks no policy up, so a diagnostic classifies on its own class and
/// severity. The shell implements it over its configured policy.
pub trait PolicyLookup: Sync {
    fn level(&self, code: Code) -> Option<PolicyLevel>;
}

impl PolicyLookup for ErrorPolicy {
    fn level(&self, code: Code) -> Option<PolicyLevel> {
        ErrorPolicy::level(self, code)
    }
}

impl PolicyLookup for () {
    fn level(&self, _code: Code) -> Option<PolicyLevel> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::FailureClass;

    #[test]
    fn a_policy_entry_names_an_advisory_code() {
        let mut policy = ErrorPolicy::default();
        policy
            .set(Code::LintEmptyStage, PolicyLevel::Deny)
            .expect("a lint code is advisory");
        assert_eq!(policy.level(Code::LintEmptyStage), Some(PolicyLevel::Deny));
        assert_eq!(
            policy.entries(),
            [(Code::LintEmptyStage, PolicyLevel::Deny)].to_vec()
        );
    }

    #[test]
    fn an_engine_or_command_code_is_refused() {
        for code in [Code::DivisionByZero, Code::CommandNotFound] {
            assert!(code.info().default_class != FailureClass::Advisory);
            let mut policy = ErrorPolicy::default();
            let error = policy
                .set(code, PolicyLevel::Allow)
                .expect_err("policy cannot govern this code");
            assert!(error.contains(code.code_str()), "{error}");
            assert!(policy.entries().is_empty());
        }
    }

    #[test]
    fn a_record_round_trips_through_its_code() {
        let policy = ErrorPolicy::from_val(&Val::Map(
            [(ustr("FSH-LNT-002"), Val::String("deny".into()))]
                .into_iter()
                .collect(),
        ))
        .expect("a live code resolves");
        assert_eq!(
            policy.entries(),
            [(Code::LintEmptyStage, PolicyLevel::Deny)].to_vec()
        );
        assert_eq!(
            policy.to_val(),
            Val::Map(
                [(ustr("FSH-LNT-002"), Val::String("deny".into()))]
                    .into_iter()
                    .collect()
            )
        );
    }
}
