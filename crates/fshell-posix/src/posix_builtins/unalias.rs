// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `unalias`.

use super::{Output, invalid_option};
use fshell_engine::Env;

/// Remove every alias with `-a`, or the ones named by the operands.
pub fn unalias_posix(args: &[String], env: &Env) -> Output {
    let mut index = 0;
    let mut all = false;
    while let Some(arg) = args.get(index) {
        match arg.as_str() {
            "--" => {
                index += 1;
                break;
            }
            "-" => break,
            "-a" => {
                all = true;
                index += 1;
            }
            flags if flags.starts_with('-') => {
                return invalid_option("unalias", flags).into();
            }
            _ => break,
        }
    }

    if all {
        for (name, _) in env.get_all_aliases() {
            env.remove_alias(&name);
        }
        return Output::default();
    }

    let mut output = Output::default();
    for name in &args[index..] {
        if env.remove_alias(name).is_none() {
            output
                .diagnostics
                .push(format!("unalias: {name}: not found"));
            output.status = 1;
        }
    }
    output
}
