// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::result_large_err)]
use crate::Env;
use fshell_core::Val;
use std::path::Path;
// Login shell detection
/// Detect whether this invocation is a login shell.
///
/// Unix convention: login shells are invoked with `argv[0][0] == '-'`.
/// We also honour `fsh --login` / `fsh -l`.
pub fn detect_login(argv0: &str, cli_login: bool) -> bool {
    cli_login || argv0.starts_with('-')
}

/// Returns true when the session is interactive (connected to a TTY).
pub fn is_interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && crate::is_stdout_a_tty()
}
// SHLVL management
/// Increment `$SHLVL` for the new shell instance.
///
/// Bash, zsh and fish all bump `SHLVL` on every new **interactive**
/// invocation.  Login shells included — every entry through `login(1)`
/// or `Terminal.app` is interactive, so the increment is unconditional
/// for interactive sessions and skipped for `fsh -c` / script mode.
///
/// The fshell `SHLVL` variable and child environment are kept in sync so that
/// both `echo $SHLVL` and child processes observe the same value.
pub fn bump_shlvl(env: &Env) {
    let host_current = std::env::var("SHLVL")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let next = host_current + 1;
    let next_str = next.to_string();
    env.set_exported_var("SHLVL", Val::String(next_str));
}

/// Ensure `$SHLVL` exists as a fshell variable so `echo $SHLVL` does not
/// error under `nounset`.  For non-interactive shells (`fsh -c`,
/// `fsh script.fsh`) we do not bump the host `SHLVL` — we just expose
/// the inherited value.  Interactive shells must use `bump_shlvl` instead.
pub fn ensure_shlvl(env: &Env) {
    if env.vars.read().contains_key("SHLVL") {
        return;
    }
    let host_val = std::env::var("SHLVL").unwrap_or_else(|_| "0".to_string());
    // Normalise non-numeric host values rather than leaking garbage.
    let normalised = host_val
        .parse::<i64>()
        .map(|n| n.to_string())
        .unwrap_or(host_val);
    {
        let mut vars = env.vars.write();
        vars.entry("SHLVL".to_string())
            .or_insert(Val::String(normalised));
    }
}
// POSIX detection
#[derive(Debug, PartialEq, Eq)]
enum PosixMarker {
    Word { text: String, reserved: bool },
    Symbol(char),
    Newline,
}

/// Tokenize only the syntax that can identify a POSIX shell construct.
///
/// This is deliberately not a shell parser. It is a conservative boundary
/// detector used after the native parser rejects input (and before plain
/// `source` auto-detection). Quoted strings, escaped words, and comments must
/// not be allowed to manufacture reserved-word or function-definition
/// markers.
fn lex_posix_markers(content: &str) -> Vec<PosixMarker> {
    let chars: Vec<char> = content.chars().collect();
    let mut markers = Vec::new();
    let mut word = String::new();
    let mut word_started = false;
    let mut word_reserved = true;

    let flush_word = |markers: &mut Vec<PosixMarker>,
                      word: &mut String,
                      word_started: &mut bool,
                      word_reserved: &mut bool| {
        if *word_started {
            markers.push(PosixMarker::Word {
                text: std::mem::take(word),
                reserved: *word_reserved,
            });
            *word_started = false;
            *word_reserved = true;
        }
    };

    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\\' => {
                word_started = true;
                word_reserved = false;
                if let Some(next) = chars.get(i + 1) {
                    // A backslash-newline is a shell line continuation and
                    // does not create a command boundary.
                    if *next != '\n' {
                        word.push(*next);
                    }
                    i += 2;
                } else {
                    i += 1;
                }
            }
            '\'' | '"' => {
                let quote = ch;
                word_started = true;
                word_reserved = false;
                i += 1;
                while i < chars.len() {
                    let quoted = chars[i];
                    if quoted == quote {
                        i += 1;
                        break;
                    }
                    if quote == '"'
                        && quoted == '\\'
                        && let Some(next) = chars.get(i + 1)
                    {
                        if *next != '\n' {
                            word.push(*next);
                        }
                        i += 2;
                    } else {
                        word.push(quoted);
                        i += 1;
                    }
                }
            }
            '#' if !word_started => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '\n' => {
                flush_word(
                    &mut markers,
                    &mut word,
                    &mut word_started,
                    &mut word_reserved,
                );
                markers.push(PosixMarker::Newline);
                i += 1;
            }
            c if c.is_whitespace() => {
                flush_word(
                    &mut markers,
                    &mut word,
                    &mut word_started,
                    &mut word_reserved,
                );
                i += 1;
            }
            ';' | '|' | '&' | '(' | ')' | '{' | '}' | '<' | '>' => {
                flush_word(
                    &mut markers,
                    &mut word,
                    &mut word_started,
                    &mut word_reserved,
                );
                markers.push(PosixMarker::Symbol(ch));
                i += 1;
            }
            _ => {
                word_started = true;
                word.push(ch);
                i += 1;
            }
        }
    }

    flush_word(
        &mut markers,
        &mut word,
        &mut word_started,
        &mut word_reserved,
    );
    markers
}

fn is_word(marker: &PosixMarker, expected: &str) -> bool {
    matches!(
        marker,
        PosixMarker::Word {
            text,
            reserved: true,
        } if text == expected
    )
}

fn is_command_boundary(marker: &PosixMarker) -> bool {
    matches!(
        marker,
        PosixMarker::Newline
            | PosixMarker::Symbol(';')
            | PosixMarker::Symbol('|')
            | PosixMarker::Symbol('&')
            | PosixMarker::Symbol('(')
            | PosixMarker::Symbol(')')
            | PosixMarker::Symbol('{')
            | PosixMarker::Symbol('}')
    )
}

fn next_non_newline(markers: &[PosixMarker], mut index: usize) -> Option<usize> {
    while matches!(markers.get(index), Some(PosixMarker::Newline)) {
        index += 1;
    }
    (index < markers.len()).then_some(index)
}

/// Where `then`, `do` and `in` occur at command position, from one pass.
///
/// Scanning from `start`, a word's command position is decided by the nearest
/// word or boundary before it, if that marker is at or after `start`. So
/// keeping the latest deciding marker per keyword answers "is there one from
/// `start` on?" with a comparison.
struct LaterKeywords {
    then: Option<usize>,
    do_: Option<usize>,
    in_: Option<usize>,
}

impl LaterKeywords {
    fn scan(markers: &[PosixMarker]) -> Self {
        let mut later = LaterKeywords {
            then: None,
            do_: None,
            in_: None,
        };
        let mut command_start = false;
        let mut decided_by = None;
        for (index, marker) in markers.iter().enumerate() {
            if let PosixMarker::Word { .. } = marker {
                if command_start {
                    if is_word(marker, "then") {
                        later.then = later.then.max(decided_by);
                    } else if is_word(marker, "do") {
                        later.do_ = later.do_.max(decided_by);
                    }
                }
                if is_word(marker, "in") {
                    later.in_ = Some(index);
                }
                command_start = matches!(
                    marker,
                    PosixMarker::Word {
                        text,
                        reserved: true,
                    } if matches!(text.as_str(), "then" | "do" | "else" | "elif")
                );
                decided_by = Some(index);
            } else if is_command_boundary(marker) {
                command_start = true;
                decided_by = Some(index);
            }
        }
        later
    }

    /// A `then` at command position somewhere from `start` on.
    fn then_from(&self, start: usize) -> bool {
        self.then.is_some_and(|decider| decider >= start)
    }

    /// A `do` at command position somewhere from `start` on.
    fn do_from(&self, start: usize) -> bool {
        self.do_.is_some_and(|decider| decider >= start)
    }

    /// A reserved `in` anywhere from `start` on.
    fn in_from(&self, start: usize) -> bool {
        self.in_.is_some_and(|index| index >= start)
    }
}

fn has_function_keyword(markers: &[PosixMarker], index: usize) -> bool {
    let Some(name_index) = next_non_newline(markers, index + 1) else {
        return false;
    };
    if !matches!(markers.get(name_index), Some(PosixMarker::Word { .. })) {
        return false;
    }
    let Some(body_index) = next_non_newline(markers, name_index + 1) else {
        return false;
    };
    if matches!(markers.get(body_index), Some(PosixMarker::Symbol('{'))) {
        return true;
    }
    if !matches!(markers.get(body_index), Some(PosixMarker::Symbol('('))) {
        return false;
    }
    let Some(close_index) = next_non_newline(markers, body_index + 1) else {
        return false;
    };
    let Some(body_index) = next_non_newline(markers, close_index + 1) else {
        return false;
    };
    matches!(
        (markers.get(close_index), markers.get(body_index)),
        (
            Some(PosixMarker::Symbol(')')),
            Some(PosixMarker::Symbol('{'))
        )
    )
}

fn has_named_function_definition(markers: &[PosixMarker], index: usize) -> bool {
    let Some(open_index) = next_non_newline(markers, index + 1) else {
        return false;
    };
    if !matches!(markers.get(open_index), Some(PosixMarker::Symbol('('))) {
        return false;
    }
    let Some(close_index) = next_non_newline(markers, open_index + 1) else {
        return false;
    };
    let Some(body_index) = next_non_newline(markers, close_index + 1) else {
        return false;
    };
    matches!(
        (markers.get(close_index), markers.get(body_index)),
        (
            Some(PosixMarker::Symbol(')')),
            Some(PosixMarker::Symbol('{'))
        )
    )
}

fn has_posix_shebang(content: &str) -> bool {
    let Some(first_line) = content.trim_start().lines().next() else {
        return false;
    };
    let Some(rest) = first_line.strip_prefix("#!") else {
        return false;
    };
    let mut words = rest.split_whitespace();
    let Some(interpreter) = words.next() else {
        return false;
    };
    let name = Path::new(interpreter)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    if name == "env" {
        let shell =
            words.find(|word| *word != "--" && !word.starts_with('-') && !is_env_assignment(word));
        return shell
            .and_then(|shell| Path::new(shell).file_name())
            .and_then(|name| name.to_str())
            .is_some_and(is_posix_shell_name);
    }
    is_posix_shell_name(name)
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.chars().enumerate().all(|(index, ch)| {
            (index == 0 && (ch == '_' || ch.is_ascii_alphabetic()))
                || (index > 0 && (ch == '_' || ch.is_ascii_alphanumeric()))
        })
}

fn is_posix_shell_name(name: &str) -> bool {
    matches!(name, "sh" | "bash" | "zsh" | "dash" | "ksh")
}

/// Detect POSIX/bash shell syntax without interpreting ordinary fshell text.
///
/// This is intentionally conservative. A shebang is authoritative; without
/// one, only unquoted function definitions and control-flow forms are strong
/// enough to cross the native/POSIX boundary. Ordinary commands such as
/// `export`, `find -exec`, or arguments containing words like `do` are valid
/// native fshell input and must not trigger delegation.
pub fn looks_like_posix(content: &str) -> bool {
    if has_posix_shebang(content) {
        return true;
    }

    let markers = lex_posix_markers(content);
    let later = LaterKeywords::scan(&markers);
    let mut command_start = true;
    for (index, marker) in markers.iter().enumerate() {
        match marker {
            PosixMarker::Word { .. } => {
                if command_start && is_word(marker, "function") {
                    if has_function_keyword(&markers, index) {
                        return true;
                    }
                } else if command_start && is_word(marker, "if") {
                    if later.then_from(index + 1) {
                        return true;
                    }
                } else if command_start
                    && (is_word(marker, "for")
                        || is_word(marker, "while")
                        || is_word(marker, "until"))
                {
                    if later.do_from(index + 1) {
                        return true;
                    }
                } else if command_start && is_word(marker, "case") {
                    if later.in_from(index + 1) {
                        return true;
                    }
                } else if command_start && has_named_function_definition(&markers, index) {
                    return true;
                }

                command_start = false;
                if matches!(
                    marker,
                    PosixMarker::Word {
                        text,
                        reserved: true,
                    } if matches!(text.as_str(), "then" | "do" | "else" | "elif")
                ) {
                    command_start = true;
                }
            }
            marker if is_command_boundary(marker) => command_start = true,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_login() {
        assert!(detect_login("-fsh", false));
        assert!(detect_login("-fshell", false));
        assert!(detect_login("fsh", true));
        assert!(!detect_login("fsh", false));
    }

    #[test]
    fn test_posix_detection_requires_unquoted_shell_syntax() {
        assert!(looks_like_posix(
            "#!/usr/bin/env FSH_TEST=1 bash\necho hi\n"
        ));
        assert!(looks_like_posix("if true; then\n  echo yes\nfi\n"));
        assert!(looks_like_posix(
            "for item in one; do\n  echo $item\ndone\n"
        ));
        assert!(looks_like_posix("case $1 in\n  one) echo yes ;;\nesac\n"));
        assert!(looks_like_posix("function greet() {\n  echo hi\n}\n"));
        assert!(looks_like_posix(
            "deactivate () {\n  unset VIRTUAL_ENV\n}\n"
        ));

        assert!(!looks_like_posix("export FOO=bar\n"));
        assert!(!looks_like_posix("find . -exec true {} +\n"));
        assert!(!looks_like_posix("echo function greet() {\n"));
        assert!(!looks_like_posix("echo \"do\"; echo \"done\"\n"));
        assert!(!looks_like_posix("echo ';;'\n"));
        assert!(!looks_like_posix("# function greet() {\necho ready\n"));
    }

    /// The definition `LaterKeywords` must agree with.
    fn command_word_from(markers: &[PosixMarker], start: usize, expected: &str) -> bool {
        let mut command_start = false;
        for marker in markers.iter().skip(start) {
            if let PosixMarker::Word { .. } = marker {
                if command_start && is_word(marker, expected) {
                    return true;
                }
                command_start = matches!(
                    marker,
                    PosixMarker::Word {
                        text,
                        reserved: true,
                    } if matches!(text.as_str(), "then" | "do" | "else" | "elif")
                );
            } else if is_command_boundary(marker) {
                command_start = true;
            }
        }
        false
    }

    #[test]
    fn later_keywords_answer_like_a_scan_from_every_position() {
        for script in [
            "if true; then\n  echo yes\nfi\n",
            "for x in a b; do echo $x; done\nwhile false\ndo :; done",
            "if c > 10 { echo then } else { echo do }\nlet x = 1 | grep then",
            "case $1 in\n one) echo in ;;\nesac\nuntil x; do y; done; echo then",
            "echo do; then x; elif do; else then",
            "",
        ] {
            let markers = lex_posix_markers(script);
            let later = LaterKeywords::scan(&markers);
            for start in 0..=markers.len() + 1 {
                assert_eq!(
                    later.then_from(start),
                    command_word_from(&markers, start, "then"),
                    "then from {start} in {script:?}"
                );
                assert_eq!(
                    later.do_from(start),
                    command_word_from(&markers, start, "do"),
                    "do from {start} in {script:?}"
                );
                assert_eq!(
                    later.in_from(start),
                    markers.iter().skip(start).any(|m| is_word(m, "in")),
                    "in from {start} in {script:?}"
                );
            }
        }
    }
}
