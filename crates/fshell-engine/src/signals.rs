// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Signal names and numbers, as `kill` and `trap` spell them.

/// The signal names, without `SIG`, in the conventional order.
pub const NAMES: &[&str] = &[
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2",
    "PIPE", "ALRM", "TERM", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ",
    "VTALRM", "PROF", "WINCH", "IO", "SYS",
];

/// The signal `spec` names: a name with or without `SIG` in either case, or
/// a decimal number.
pub fn number(spec: &str) -> Option<libc::c_int> {
    if let Ok(number) = spec.parse::<libc::c_int>() {
        return Some(number.abs());
    }
    let upper = spec.to_ascii_uppercase();
    let name = upper.strip_prefix("SIG").unwrap_or(&upper);
    Some(match name {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "QUIT" => libc::SIGQUIT,
        "ILL" => libc::SIGILL,
        "TRAP" => libc::SIGTRAP,
        "ABRT" | "IOT" => libc::SIGABRT,
        "BUS" => libc::SIGBUS,
        "FPE" => libc::SIGFPE,
        "KILL" => libc::SIGKILL,
        "USR1" => libc::SIGUSR1,
        "SEGV" => libc::SIGSEGV,
        "USR2" => libc::SIGUSR2,
        "PIPE" => libc::SIGPIPE,
        "ALRM" => libc::SIGALRM,
        "TERM" => libc::SIGTERM,
        "CHLD" | "CLD" => libc::SIGCHLD,
        "CONT" => libc::SIGCONT,
        "STOP" => libc::SIGSTOP,
        "TSTP" => libc::SIGTSTP,
        "TTIN" => libc::SIGTTIN,
        "TTOU" => libc::SIGTTOU,
        "URG" => libc::SIGURG,
        "XCPU" => libc::SIGXCPU,
        "XFSZ" => libc::SIGXFSZ,
        "VTALRM" => libc::SIGVTALRM,
        "PROF" => libc::SIGPROF,
        "WINCH" => libc::SIGWINCH,
        "IO" | "POLL" => libc::SIGIO,
        "SYS" => libc::SIGSYS,
        _ => return None,
    })
}

/// The name of signal `number`, without `SIG`.
pub fn name(number: libc::c_int) -> Option<&'static str> {
    NAMES
        .iter()
        .copied()
        .find(|name| self::number(name) == Some(number))
}

/// Whether a signal nobody handles ends the process. The others are ignored
/// or stop it.
pub fn terminates_by_default(number: libc::c_int) -> bool {
    !matches!(
        number,
        libc::SIGCHLD
            | libc::SIGCONT
            | libc::SIGURG
            | libc::SIGWINCH
            | libc::SIGSTOP
            | libc::SIGTSTP
            | libc::SIGTTIN
            | libc::SIGTTOU
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_numbers_agree_in_every_spelling() {
        for name in NAMES {
            let number = number(name).expect("a listed name has a number");
            assert_eq!(super::name(number), Some(*name));
            assert_eq!(self::number(&format!("SIG{name}")), Some(number));
            assert_eq!(self::number(&name.to_ascii_lowercase()), Some(number));
            assert_eq!(self::number(&number.to_string()), Some(number));
        }
        assert_eq!(number("NOPE"), None);
    }
}
