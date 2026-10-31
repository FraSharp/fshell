// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use fshell_engine::Env;

/// POSIX `shift [n]` — rotate positional parameters left by n (default 1).
/// We store positional params in `env.vars["@"]` as Val::List and `env.vars["#"]` count.
pub fn shift_posix(env: &Env, n: usize) -> Result<(), String> {
    let mut vars = env.vars.write();
    let list = vars
        .get("@")
        .cloned()
        .unwrap_or(fshell_core::Val::List(Vec::new()));
    if let fshell_core::Val::List(items) = list {
        if n > items.len() {
            return Err(format!(
                "shift: shift count {} exceeds positional parameter count {}",
                n,
                items.len()
            ));
        }
        let remaining = items.into_iter().skip(n).collect::<Vec<_>>();
        crate::positional::replace(&mut vars, remaining);
    }
    Ok(())
}

/// POSIX `set`: change shell options, replace the positional parameters, or
/// with no operands list the shell's variables.
///
/// Options come first, as `-` or `+` followed by one or more letters, and
/// `-o name`; the first operand that is not an option, or everything after
/// `--`, becomes the positional parameters. `set -` ends the options and
/// turns off `-x` and `-v`.
pub fn set_posix(env: &Env, args: &[String]) -> Result<Option<String>, String> {
    if args.is_empty() {
        return Ok(Some(list_variables(env)));
    }
    let mut index = 0;
    let mut positional = None;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            positional = Some(&args[index + 1..]);
            break;
        }
        if argument == "-" {
            let mut opts = env.options.write();
            opts.xtrace = false;
            opts.verbose = false;
            positional = (index + 1 < args.len()).then(|| &args[index + 1..]);
            break;
        }
        let enable = match argument.chars().next() {
            Some('-') => true,
            Some('+') => false,
            _ => {
                positional = Some(&args[index..]);
                break;
            }
        };
        for letter in argument[1..].chars() {
            if letter == 'o' {
                index += 1;
                match args.get(index) {
                    Some(name) => {
                        if !set_named_option(name, enable, env, &mut env.options.write()) {
                            return Err(format!("set: {name}: invalid option name"));
                        }
                    }
                    // `set -o` prints the options; `set +o` prints commands that
                    // restore them.
                    None => {
                        let nounset = env.posix_nounset.load(std::sync::atomic::Ordering::Relaxed);
                        return Ok(Some(list_named_options(
                            &env.options.read(),
                            nounset,
                            !enable,
                        )));
                    }
                }
                continue;
            }
            let name = match letter {
                'a' => "allexport",
                'C' => "noclobber",
                'e' => "errexit",
                'f' => "noglob",
                // Commands are always looked up through the hashed PATH.
                'h' => continue,
                'n' => "noexec",
                'u' => "nounset",
                'v' => "verbose",
                'x' => "xtrace",
                other => {
                    let sign = if enable { '-' } else { '+' };
                    return Err(format!("set: {sign}{other}: invalid option"));
                }
            };
            set_named_option(name, enable, env, &mut env.options.write());
        }
        index += 1;
    }
    if let Some(arguments) = positional {
        let values = arguments
            .iter()
            .map(|argument| fshell_core::Val::String(argument.clone()))
            .collect();
        crate::positional::replace(&mut env.vars.write(), values);
    }
    Ok(None)
}

/// Every shell variable as `name='value'`, sorted by name, in a form that
/// can be read back.
fn list_variables(env: &Env) -> String {
    let mut variables = std::collections::BTreeMap::new();
    let vars = env.vars.read();
    if let Some(fshell_core::Val::Map(environment)) = vars.get("env") {
        for (name, value) in environment {
            variables.insert(name.to_string(), value.to_text());
        }
    }
    for (name, value) in vars.iter() {
        let identifier = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if identifier && name != "env" {
            variables.insert(name.clone(), value.to_text());
        }
    }
    variables
        .into_iter()
        .map(|(name, value)| format!("{name}='{}'\n", value.replace('\'', "'\\''")))
        .collect()
}

/// Set one named shell option (`set -o name` / `set +o name`).
///
/// Returns false for a name this shell does not implement, which the caller
/// reports: POSIX names only a few, and quietly ignoring the rest is how a script
/// ends up running with weaker settings than it asked for.
fn set_named_option(
    name: &str,
    enable: bool,
    env: &Env,
    opts: &mut fshell_engine::ShellOptions,
) -> bool {
    match name {
        "errexit" => opts.errexit = enable,
        "nounset" => {
            // The POSIX engine keeps its own `-u` state; `ShellOptions::nounset`
            // is native's, and its default is not a POSIX setting.
            env.posix_nounset
                .store(enable, std::sync::atomic::Ordering::Relaxed);
        }
        "allexport" => opts.allexport = enable,
        "verbose" => opts.verbose = enable,
        "xtrace" => opts.xtrace = enable,
        "noexec" => opts.noexec = enable,
        "noglob" => opts.noglob = enable,
        "noclobber" => opts.noclobber = enable,
        "pipefail" => opts.pipefail = enable,
        _ => return false,
    }
    true
}

/// Render the implemented options for `set -o` (readable) or `set +o` (a command
/// that would restore them), the way POSIX requires.
fn list_named_options(
    opts: &fshell_engine::ShellOptions,
    nounset: bool,
    as_commands: bool,
) -> String {
    let options = [
        ("allexport", opts.allexport),
        ("errexit", opts.errexit),
        ("nounset", nounset),
        ("xtrace", opts.xtrace),
        ("noexec", opts.noexec),
        ("noglob", opts.noglob),
        ("noclobber", opts.noclobber),
        ("pipefail", opts.pipefail),
        ("verbose", opts.verbose),
    ];
    let mut out = String::new();
    for (name, enabled) in options {
        if as_commands {
            let sign = if enabled { "-o" } else { "+o" };
            out.push_str(&format!("set {sign} {name}\n"));
        } else {
            let state = if enabled { "on" } else { "off" };
            out.push_str(&format!("{name:<15}{state}\n"));
        }
    }
    out
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
mod tests {
    use super::*;
    use fshell_core::Val;

    #[test]
    fn test_shift_basic() {
        let env = Env::for_command();
        set_posix(
            &env,
            &[
                "--".to_string(),
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
            ],
        )
        .unwrap();
        shift_posix(&env, 1).unwrap();
        assert_eq!(
            env.vars.read().get("1"),
            Some(&Val::String("b".to_string()))
        );
        assert_eq!(env.vars.read().get("#"), Some(&Val::Int(2)));
    }

    #[test]
    fn test_shift_by_two() {
        let env = Env::for_command();
        set_posix(
            &env,
            &[
                "--".to_string(),
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
            ],
        )
        .unwrap();
        shift_posix(&env, 2).unwrap();
        assert_eq!(
            env.vars.read().get("1"),
            Some(&Val::String("c".to_string()))
        );
    }

    #[test]
    fn test_set_flags() {
        let env = Env::for_command();
        set_posix(&env, &["-e".to_string()]).unwrap();
        assert!(env.options.read().errexit);
        set_posix(&env, &["+e".to_string()]).unwrap();
        assert!(!env.options.read().errexit);
    }
}

#[cfg(test)]
mod argument_updates {
    use super::*;
    use fshell_core::Val;

    fn wide_arguments() -> Vec<String> {
        std::iter::once("--".into())
            .chain((1..=80).map(|index| format!("arg-{index}")))
            .collect()
    }

    #[test]
    fn shift_rebuilds_numbered_bindings_without_a_fixed_index_limit() {
        let env = Env::for_command();
        set_posix(&env, &wide_arguments()).expect("wide arguments");
        shift_posix(&env, 79).expect("shift");
        let bindings: Vec<_> = env
            .vars
            .read()
            .iter()
            .filter(|(name, _)| {
                name.as_str() == "@"
                    || name.as_str() == "#"
                    || name.bytes().all(|byte| byte.is_ascii_digit())
            })
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        let expected: std::collections::HashMap<_, _> = [
            (
                "@".to_string(),
                Val::List(vec![Val::String("arg-80".into())]),
            ),
            ("#".to_string(), Val::Int(1)),
            ("1".to_string(), Val::String("arg-80".into())),
        ]
        .into_iter()
        .collect();
        assert_eq!(
            bindings
                .into_iter()
                .collect::<std::collections::HashMap<_, _>>(),
            expected
        );
    }

    #[test]
    fn set_clears_stale_arguments_with_and_without_option_prefixes() {
        for args in [vec!["--".into()], vec!["-e".into(), "--".into()]] {
            let env = Env::for_command();
            set_posix(&env, &wide_arguments()).expect("wide arguments");
            set_posix(&env, &args).expect("empty arguments");
            assert_eq!(env.vars.read().get("@"), Some(&Val::List(Vec::new())));
            assert_eq!(env.vars.read().get("#"), Some(&Val::Int(0)));
            assert!(
                !env.vars
                    .read()
                    .keys()
                    .any(|name| name.bytes().all(|byte| byte.is_ascii_digit()))
            );
        }
    }

    #[test]
    fn invalid_shift_preserves_every_binding() {
        let env = Env::for_command();
        set_posix(&env, &["--".into(), "original".into()]).expect("arguments");
        let before = env.vars.read().clone();
        assert!(shift_posix(&env, 2).is_err());
        assert_eq!(*env.vars.read(), before);
    }
}
