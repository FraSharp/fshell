// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::Val;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub struct SpecialVars {
    shell_start: Instant,
    random: Random,
}

impl Default for SpecialVars {
    fn default() -> Self {
        Self::new()
    }
}

impl SpecialVars {
    pub fn new() -> Self {
        Self {
            shell_start: Instant::now(),
            random: Random::seeded(),
        }
    }

    pub fn resolve(&self, name: &str) -> Option<Val> {
        match name {
            "RANDOM" => Some(Val::Int(self.random.next_15_bits())),
            "SECONDS" => Some(Val::Int(self.shell_start.elapsed().as_secs() as i64)),
            "EPOCHSECONDS" => Some(Val::Int(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs() as i64,
            )),
            "EPOCHREALTIME" => Some(Val::Float(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs_f64(),
            )),
            "FSHPID" => Some(Val::Int(std::process::id() as i64)),
            "COLUMNS" => {
                let (columns, _) = fshell_tty::standard_stream_size()?;
                Some(Val::Int(i64::from(columns)))
            }
            "LINES" => {
                let (_, rows) = fshell_tty::standard_stream_size()?;
                Some(Val::Int(i64::from(rows)))
            }
            "HOSTNAME" => hostname().map(Val::String),
            "OSTYPE" => {
                #[cfg(target_os = "macos")]
                {
                    Some(Val::String("macos".to_string()))
                }
                #[cfg(target_os = "linux")]
                {
                    Some(Val::String("linux".to_string()))
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                {
                    Some(Val::String(std::env::consts::OS.to_string()))
                }
            }
            "TERM" => std::env::var("TERM").ok().map(Val::String),
            _ => None,
        }
    }
}

/// The generator behind `$RANDOM`: SplitMix64, seeded per shell from the
/// operating system. It only needs to be unpredictable enough for scripts,
/// not for secrets.
struct Random {
    state: AtomicU64,
}

impl Random {
    fn seeded() -> Self {
        let seed = getrandom::u64().unwrap_or_else(|_| {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64;
            nanos ^ u64::from(std::process::id()).rotate_left(32)
        });
        Self {
            state: AtomicU64::new(seed),
        }
    }

    /// A value in `0..=32767`, the range a POSIX shell's `RANDOM` gives.
    fn next_15_bits(&self) -> i64 {
        const GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut z = self
            .state
            .fetch_add(GAMMA, Ordering::Relaxed)
            .wrapping_add(GAMMA);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^= z >> 31;
        (z >> 49) as i64
    }
}

/// The machine's name as the user knows it.
///
/// `HOSTNAME` is what a container or a shell started from a preset environment
/// reports; it wins, as it does in bash, because `gethostname` can return a
/// name the user never sees (a machine ID, or a name assigned after the
/// environment was built).
pub fn hostname() -> Option<String> {
    if let Ok(host) = std::env::var("HOSTNAME")
        && !host.is_empty()
    {
        return Some(host);
    }
    let mut buffer = [0u8; 256];
    // SAFETY: `buffer` is a valid, writable buffer of exactly the length passed
    // with it, and `gethostname` writes at most that many bytes.
    let result = unsafe {
        libc::gethostname(
            buffer.as_mut_ptr().cast::<libc::c_char>(),
            buffer.len() as libc::size_t,
        )
    };
    if result != 0 {
        return None;
    }
    let length = buffer
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(buffer.len());
    Some(String::from_utf8_lossy(&buffer[..length]).into_owned())
}
