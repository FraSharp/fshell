// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `umask`.
//!
//! The utility takes no option of its own (fsh does not implement `-S` or
//! `-p`), so an option word is refused rather than read as a mask.

use super::{Output, invalid_option};

/// Print the mask, or set it from the octal operand.
pub fn umask_posix(args: &[String]) -> Output {
    let mut index = 0;
    if let Some(first) = args.first() {
        match first.as_str() {
            "--" => index = 1,
            "-" => {}
            flags if flags.starts_with('-') => {
                return invalid_option("umask", flags).into();
            }
            _ => {}
        }
    }

    let Some(mask_arg) = args.get(index) else {
        // Reading the mask requires a set-then-restore round trip.
        let current = unsafe { libc::umask(0o022 as libc::mode_t) };
        unsafe { libc::umask(current) };
        return Output {
            stdout: format!("{:04o}\n", current),
            ..Output::default()
        };
    };
    let parsed = i32::from_str_radix(mask_arg.trim_start_matches('0'), 8)
        .or_else(|_| i32::from_str_radix(mask_arg, 8));
    match parsed {
        Ok(mask) => {
            unsafe { libc::umask(mask as libc::mode_t) };
            Output::default()
        }
        Err(_) => Output {
            status: 1,
            diagnostics: vec![format!("umask: invalid mask: {mask_arg}")],
            ..Output::default()
        },
    }
}
