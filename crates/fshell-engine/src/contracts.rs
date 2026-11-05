// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

/// Resolves the record fields a builtin emits from the words it was given.
pub type RecordSchema = fn(&[fshell_core::Val]) -> &'static [&'static str];

/// Preferred representation of an external producer's stdout. Native typed
/// producers retain their records; this preference never stringifies them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputPreference {
    #[default]
    Records,
    Bytes,
}

/// How a builtin that shares its name with a standard utility divides the
/// invocations between itself and the utility on PATH. Shadowing must never
/// take an interface away: whatever the builtin does not do the way the
/// utility does goes to the utility.
#[derive(Clone, Copy, Debug)]
pub struct Shadowing {
    /// Whether the builtin implements these arguments. When it does not — an
    /// option only the utility knows, such as `sort -n` or `cat -v` — the
    /// invocation goes to the utility.
    pub accepts: fn(&[fshell_core::Val]) -> bool,
    /// Whether these arguments read standard input. A builtin's input is the
    /// pipeline feeding it, so with no pipeline such an invocation goes to the
    /// utility, which reads the shell's standard input. `None` means the
    /// builtin never reads it.
    pub reads_stdin: Option<fn(&[fshell_core::Val]) -> bool>,
    /// Whether, for these arguments, the utility presents the output that
    /// nothing in the shell consumes ([`crate::Env::writes_directly`]). A
    /// shadowing builtin's direct output must read as the utility's: `du`
    /// renders that text itself, while `git log` leaves its full messages,
    /// colours and pager to `git`, keeping its records for pipelines. `None`
    /// means the builtin presents it.
    pub utility_presents: Option<fn(&[fshell_core::Val]) -> bool>,
}

/// Registry metadata, not parser keyword knowledge. Re-registering a handler
/// resets its contract; aliases, functions, and disabled builtins do not inherit
/// the contract of a builtin they shadow.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuiltinContract {
    pub input: InputPreference,
    pub query: bool,
    /// For a builtin that shares its name with a standard utility: how the
    /// invocations divide between the builtin and the utility on PATH.
    pub shadows: Option<Shadowing>,
    /// The builtin takes shell words — paths, flags, names — so a number or
    /// boolean argument (`ls -1`, `cat 2024`) reaches it as its text.
    pub word_arguments: bool,
    /// The record fields the builtin emits, given its arguments. A producer
    /// such as `ls` or `ps` declares them so a downstream stage can offer them
    /// (`ls | filter <TAB>`); a command whose output shape depends on its
    /// subcommand, such as `git`, resolves them from the words it was given.
    pub schema: Option<RecordSchema>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Env;
    use std::sync::Arc;

    #[test]
    fn contracts_do_not_survive_handler_replacement_or_shadowing() {
        let env = Env::for_command();
        let handler: crate::BuiltinHandler = Arc::new(|_, _, _, _, _| Ok(()));
        let contract = BuiltinContract {
            input: InputPreference::Bytes,
            query: true,
            ..Default::default()
        };
        env.register_builtin_with_contract("search", handler.clone(), contract);
        assert!(env.builtin_contract("search").query);
        env.register_builtin("search", handler.clone());
        assert!(!env.builtin_contract("search").query);
        env.register_builtin_with_contract("search", handler.clone(), contract);
        env.register_alias("search", "echo override");
        assert_eq!(
            env.builtin_contract("search").input,
            InputPreference::Records
        );
        env.aliases.write().clear();
        env.options.write().disabled_builtins.push("search".into());
        assert!(!env.builtin_contract("search").query);
        env.options.write().disabled_builtins.clear();
        env.fns.write().insert("search".into(), Default::default());
        assert!(!env.builtin_contract("search").query);
    }

    #[test]
    fn the_utility_presents_only_output_nothing_in_the_shell_consumes() {
        // `sh` stands in for any shadowed utility: it exists on every PATH.
        let mut env = Env::for_command();
        let handler: crate::BuiltinHandler = Arc::new(|_, _, _, _, _| Ok(()));
        let presented = |args: &[fshell_core::Val]| args.is_empty();
        env.register_builtin_with_contract(
            "sh",
            handler,
            BuiltinContract {
                shadows: Some(Shadowing {
                    accepts: |_| true,
                    reads_stdin: None,
                    utility_presents: Some(presented),
                }),
                ..Default::default()
            },
        );
        let word = [fshell_core::Val::String("records".into())];

        env.is_last_stage = true;
        assert!(env.builtin_declines("sh", &[], false), "direct output");
        assert!(
            env.builtin_declines("sh", &[], true),
            "direct, even when fed"
        );
        assert!(
            !env.builtin_declines("sh", &word, false),
            "arguments the builtin presents itself"
        );

        env.is_captured = true;
        assert!(!env.builtin_declines("sh", &[], false), "captured output");
        env.is_captured = false;
        env.is_last_stage = false;
        assert!(
            !env.builtin_declines("sh", &[], false),
            "a later stage consumes it"
        );
    }
}
