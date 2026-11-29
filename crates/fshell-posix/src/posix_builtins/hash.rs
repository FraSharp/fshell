// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `hash`.
//!
//! fsh keeps no command hash table of its own: the engine's PATH cache is
//! what remembers lookups, and `-r` clears it. An operand names a command to
//! remember, but the cache fills itself at the next lookup, so operands write
//! nothing.

use super::{Output, invalid_option};

/// `hash [-r] [name...]`, which takes no other option.
pub fn hash_posix(args: &[String]) -> Output {
    for arg in args {
        match arg.as_str() {
            "--" | "-" => break,
            flags if flags.starts_with("--") => {
                return invalid_option("hash", flags).into();
            }
            flags if flags.starts_with('-') => {
                for letter in flags[1..].chars() {
                    if letter == 'r' {
                        fshell_engine::invalidate_path_cache();
                    } else {
                        return invalid_option("hash", &format!("-{letter}")).into();
                    }
                }
            }
            _ => break,
        }
    }
    Output::default()
}
