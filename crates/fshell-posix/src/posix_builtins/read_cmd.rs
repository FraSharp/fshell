// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX `read` builtin implementation.
//!
//! Supports the shell options scripts use: `-r`, `-p`, `-n`, `-N`, `-d`,
//! `-a`, `-u`, `-t` and `-s`. The line itself is read by the shared descriptor
//! helpers so a pipeline loses only the bytes this call consumed.

use fshell_core::Val;
use fshell_engine::Env;
use fshell_engine::read_input::{DescriptorLines, assign_read_line, read_logical_line, read_until};
use std::io::Write;

/// Read one logical line from the selected descriptor and assign its fields.
/// Status 1 at end of input, even when a final unterminated line was assigned.
pub async fn read_posix(args: &[String], env: &Env) -> Result<i32, (i32, String)> {
    let mut raw_mode = false;
    let mut silent = false;
    let mut prompt: Option<String> = None;
    let mut max_chars: Option<usize> = None;
    let mut delimiter: Option<u8> = None;
    let mut array_name: Option<String> = None;
    let mut descriptor_number = 0i32;
    let mut timeout: Option<f64> = None;
    let mut names = Vec::new();

    let mut index = 0usize;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--" {
            names.extend(args[index + 1..].iter().cloned());
            break;
        }
        if !argument.starts_with('-') || argument == "-" {
            names.push(argument.clone());
            index += 1;
            continue;
        }

        let mut position = 1usize;
        while position < argument.len() {
            let option = argument[position..]
                .chars()
                .next()
                .expect("position is inside the argument");
            position += option.len_utf8();
            let takes_value = matches!(option, 'p' | 'n' | 'N' | 'd' | 'a' | 'u' | 't' | 'i');
            let value = if takes_value {
                if position < argument.len() {
                    let attached = argument[position..].to_string();
                    position = argument.len();
                    attached
                } else {
                    index += 1;
                    args.get(index).cloned().unwrap_or_default()
                }
            } else {
                String::new()
            };
            match option {
                'r' => raw_mode = true,
                's' => silent = true,
                'e' => {}
                'p' => prompt = Some(value),
                'n' => {
                    max_chars = value.parse().ok();
                    if delimiter.is_none() {
                        delimiter = Some(b'\n');
                    }
                }
                'N' => max_chars = value.parse().ok(),
                'd' => {
                    delimiter = Some(value.as_bytes().first().copied().unwrap_or(0));
                }
                'a' => array_name = Some(value),
                'u' => descriptor_number = value.parse().unwrap_or(0),
                't' => timeout = value.parse().ok(),
                'i' => {}
                _ => return Err((2, format!("read: -{option}: invalid option"))),
            }
        }
        index += 1;
    }

    let Some(descriptor) = env.descriptor(descriptor_number) else {
        return Err((1, format!("read: {descriptor_number}: Bad file descriptor")));
    };
    // A line read from the terminal needs its own discipline: the session
    // holds it raw for the line editor, which is not reading while this
    // command runs.
    let terminal = unsafe { libc::isatty(descriptor.as_raw_fd()) == 1 };
    let _cooked = if terminal {
        Some(
            fshell_engine::cook_terminal_for_reading()
                .map_err(|error| (1, format!("read: {error}")))?,
        )
    } else {
        None
    };

    if let Some(prompt) = prompt {
        let mut stderr = std::io::stderr();
        let _ = stderr.write_all(prompt.as_bytes());
        let _ = stderr.flush();
    }

    let _echo_guard = if silent && terminal {
        EchoGuard::new(descriptor.as_raw_fd())
    } else {
        EchoGuard::disabled()
    };

    let read = async {
        if max_chars.is_some() || delimiter.is_some() {
            read_until(&descriptor, delimiter, max_chars, raw_mode).await
        } else {
            read_logical_line(&mut DescriptorLines(&descriptor), raw_mode).await
        }
    };
    let line = match timeout {
        Some(seconds) => {
            match tokio::time::timeout(std::time::Duration::from_secs_f64(seconds.max(0.0)), read)
                .await
            {
                Ok(result) => result.map_err(|error| (1, format!("read: read error: {error}")))?,
                Err(_) => {
                    for name in &names {
                        env.set_shell_var(name, Val::String(String::new()));
                    }
                    return Ok(1);
                }
            }
        }
        None => read
            .await
            .map_err(|error| (1, format!("read: read error: {error}")))?,
    };

    if let Some(array_name) = array_name {
        let ifs = env
            .vars
            .read()
            .get("IFS")
            .map(Val::to_text)
            .unwrap_or_else(|| " \t\n".to_string());
        let fields = crate::expand::split_ifs(&line.text, &ifs)
            .into_iter()
            .map(Val::String)
            .collect();
        env.set_shell_var(&array_name, Val::List(fields));
        return Ok(if line.terminated { 0 } else { 1 });
    }

    Ok(assign_read_line(env, &names, line))
}

/// Temporarily disable terminal echo for `read -s`.
struct EchoGuard {
    descriptor: i32,
    original: Option<libc::termios>,
}

impl EchoGuard {
    fn new(descriptor: i32) -> Self {
        let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
        // SAFETY: termios is a plain struct; both calls use live descriptors.
        if unsafe { libc::tcgetattr(descriptor, &mut original) } != 0 {
            return Self {
                descriptor,
                original: None,
            };
        }
        let mut hidden = original;
        hidden.c_lflag &= !(libc::ECHO);
        // SAFETY: `hidden` came from the descriptor's current settings.
        unsafe {
            libc::tcsetattr(descriptor, libc::TCSANOW, &hidden);
        }
        Self {
            descriptor,
            original: Some(original),
        }
    }

    fn disabled() -> Self {
        Self {
            descriptor: -1,
            original: None,
        }
    }
}

impl Drop for EchoGuard {
    fn drop(&mut self) {
        if let Some(original) = &self.original {
            // SAFETY: restoring the settings read when the guard was created.
            unsafe {
                libc::tcsetattr(self.descriptor, libc::TCSANOW, original);
            }
        }
    }
}
