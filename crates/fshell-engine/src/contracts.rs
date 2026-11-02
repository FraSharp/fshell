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

/// Registry metadata, not parser keyword knowledge. Re-registering a handler
/// resets its contract; aliases, functions, and disabled builtins do not inherit
/// the contract of a builtin they shadow.
#[derive(Clone, Copy, Debug, Default)]
pub struct BuiltinContract {
    pub input: InputPreference,
    pub query: bool,
    /// For a builtin that shadows a standard utility: whether it implements
    /// these arguments. When it does not — an option only the utility knows,
    /// such as `sort -n` or `cat -v` — the invocation goes to the utility on
    /// PATH instead, so shadowing never takes an interface away. `None`
    /// means the builtin takes any arguments.
    pub accepts: Option<fn(&[fshell_core::Val]) -> bool>,
    /// For a builtin that shadows a standard utility: whether these arguments
    /// read standard input. A builtin's input is the pipeline feeding it, so
    /// with no pipeline such an invocation goes to the utility, which reads
    /// the shell's standard input. `None` means it never reads it.
    pub reads_stdin: Option<fn(&[fshell_core::Val]) -> bool>,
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
}
