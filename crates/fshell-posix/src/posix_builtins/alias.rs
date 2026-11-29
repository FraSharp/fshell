// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `alias`.

use super::{Output, invalid_option};
use fshell_engine::Env;

/// List the aliases, list the named ones, or define `name=value` operands.
/// `-p` asks for the listing format, which is the only format fsh writes.
pub fn alias_posix(args: &[String], prefix_assignments: &[(String, String)], env: &Env) -> Output {
    // `name=value` before the command word reaches the builtin as a prefix
    // assignment, not as an argument, so definitions come from both places.
    for (name, value) in prefix_assignments {
        env.register_alias(name, value);
    }

    let mut index = 0;
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "--" => {
                index += 1;
                break;
            }
            "-" => break,
            "-p" => index += 1,
            flags if flags.starts_with('-') => {
                return invalid_option("alias", flags).into();
            }
            _ => break,
        }
    }
    let operands = &args[index..];
    let defines =
        !prefix_assignments.is_empty() || operands.iter().any(|operand| operand.contains('='));

    if operands.is_empty() && !defines {
        let mut stdout = String::new();
        for (name, expansion) in env.get_all_aliases() {
            stdout.push_str(&format!("alias {name}='{expansion}'\n"));
        }
        return Output {
            stdout,
            ..Output::default()
        };
    }

    let mut output = Output::default();
    for operand in operands {
        if let Some((name, value)) = operand.split_once('=') {
            env.register_alias(name, value);
        } else if let Some(expansion) = env.get_alias(operand) {
            output
                .stdout
                .push_str(&format!("alias {operand}='{expansion}'\n"));
        } else {
            output
                .diagnostics
                .push(format!("alias: {operand}: not found"));
            output.status = 1;
        }
    }
    output
}
