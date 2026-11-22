// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! What `help` documents: each registered command by its specification, and
//! the topics that name no command.

use super::topics::{HelpCategory, HelpTopic, TOPICS};
use fshell_core::{FxIndexMap, Val};
use fshell_engine::Env;
use fshell_engine::command::{CommandSpec, Example};

/// One documented subject.
#[derive(Clone, Copy)]
pub enum Entry {
    /// A command, documented by its specification.
    Command(&'static CommandSpec),
    /// A pipeline stage, language construct or concept.
    Topic(&'static HelpTopic),
}

/// Every command `env` would run from its specification, by name, then every
/// topic in listing order.
pub fn entries(env: &Env) -> Vec<Entry> {
    let mut commands: Vec<&'static CommandSpec> = env
        .command_specs()
        .into_iter()
        .filter(|spec| {
            env.command_spec(spec.name)
                .is_some_and(|registered| std::ptr::eq(registered, *spec))
        })
        .collect();
    commands.sort_by_key(|spec| spec.name);
    commands.dedup_by_key(|spec| spec.name);
    commands
        .into_iter()
        .map(Entry::Command)
        .chain(TOPICS.iter().map(Entry::Topic))
        .collect()
}

/// The entry named `name`: a command, then a topic.
pub fn find(env: &Env, name: &str) -> Option<Entry> {
    env.command_spec(name)
        .map(Entry::Command)
        .or_else(|| super::find_topic(name).map(Entry::Topic))
}

impl Entry {
    pub fn name(self) -> &'static str {
        match self {
            Entry::Command(spec) => spec.name,
            Entry::Topic(topic) => topic.name,
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Entry::Command(spec) => spec.summary,
            Entry::Topic(topic) => topic.summary,
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Entry::Command(spec) => spec.description,
            Entry::Topic(topic) => topic.description,
        }
    }

    pub fn category(self) -> HelpCategory {
        match self {
            Entry::Command(_) => HelpCategory::Builtin,
            Entry::Topic(topic) => topic.category,
        }
    }

    pub fn syntax(self) -> String {
        match self {
            Entry::Command(spec) => spec.synopsis(),
            Entry::Topic(topic) => topic.syntax.to_string(),
        }
    }

    pub fn examples(self) -> &'static [Example] {
        match self {
            Entry::Command(spec) => spec.examples,
            Entry::Topic(topic) => topic.examples,
        }
    }

    pub fn related(self) -> &'static [&'static str] {
        match self {
            Entry::Command(spec) => spec.related,
            Entry::Topic(topic) => topic.related,
        }
    }

    /// Each option with its spellings and description; a topic has none.
    pub fn options(self) -> Vec<(String, &'static str)> {
        match self {
            Entry::Command(spec) => spec
                .signature
                .flags
                .iter()
                .map(|flag| (flag.forms(), flag.description))
                .collect(),
            Entry::Topic(_) => Vec::new(),
        }
    }

    /// The entry as a record: the same fields for a command and a topic.
    pub fn to_val(self) -> Val {
        let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
        let text = |value: &str| Val::String(value.to_string());
        let category = self.category();
        map.insert(ustr::ustr("name"), text(self.name()));
        map.insert(ustr::ustr("category"), text(category.key()));
        map.insert(ustr::ustr("category_label"), text(category.label()));
        map.insert(ustr::ustr("summary"), text(self.summary()));
        map.insert(ustr::ustr("description"), text(self.description()));
        map.insert(ustr::ustr("syntax"), Val::String(self.syntax()));
        map.insert(
            ustr::ustr("examples"),
            Val::List(
                self.examples()
                    .iter()
                    .map(|example| {
                        let mut entry = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                        entry.insert(ustr::ustr("input"), text(example.input));
                        entry.insert(ustr::ustr("explanation"), text(example.explanation));
                        Val::Map(entry)
                    })
                    .collect(),
            ),
        );
        map.insert(
            ustr::ustr("flags"),
            Val::List(
                self.options()
                    .into_iter()
                    .map(|(flag, description)| {
                        let mut entry = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
                        entry.insert(ustr::ustr("flag"), Val::String(flag));
                        entry.insert(ustr::ustr("desc"), text(description));
                        Val::Map(entry)
                    })
                    .collect(),
            ),
        );
        map.insert(
            ustr::ustr("related"),
            Val::List(self.related().iter().map(|name| text(name)).collect()),
        );
        Val::Map(map)
    }
}
