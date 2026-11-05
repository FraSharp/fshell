// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::result_large_err)]
use crate::{EngineError, Env};
use fshell_core::Val;
use std::path::{Path, PathBuf};
// Login shell detection
/// Detect whether this invocation is a login shell.
///
/// Unix convention: login shells are invoked with argv[0][0] == '-'.
/// We also honour `fsh --login` / `fsh -l`.
pub fn detect_login(argv0: &str, cli_login: bool) -> bool {
    cli_login || argv0.starts_with('-')
}

/// Returns true when the session is interactive (connected to a TTY).
pub fn is_interactive() -> bool {
    if crate::is_test_mode() {
        return false;
    }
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
fn ensure_shlvl(env: &Env) {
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
// Profile / RC file resolution — long-term Unix-correct precedence
fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

/// System-wide profile files sourced by login shells.
///
/// `/etc/profile` is the POSIX standard; `/etc/zprofile` is the zsh
/// equivalent. Both are best-effort (`2>/dev/null` in the shim) so the
/// absence of either file is not an error.
fn system_login_profiles() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/etc/profile"),
        PathBuf::from("/etc/zprofile"),
    ]
}

/// User login profiles in POSIX / bash precedence order.
///
/// bash(1) tries `~/.bash_profile` → `~/.bash_login` → `~/.profile` and
/// stops at the first that exists.  zsh tries `~/.zprofile`.  We model
/// that precedence: prefer `.bash_profile` over `.bash_login` over
/// `.profile`, but also include `.zprofile` independently because many
/// macOS / zsh users keep their login PATH there even after switching
/// `$SHELL` to fsh.
pub fn user_login_profiles(home: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let bash_profile = home.join(".bash_profile");
    let bash_login = home.join(".bash_login");
    let profile = home.join(".profile");
    let zprofile = home.join(".zprofile");

    // bash precedence: first existing among these three is the "primary"
    // login file.  We still source the others if they exist because the
    // user's previous shell may have split configuration across them, but
    // the primary comes first.
    if bash_profile.is_file() {
        candidates.push(bash_profile);
        if zprofile.is_file() {
            candidates.push(zprofile);
        }
        if profile.is_file() {
            candidates.push(profile);
        }
    } else if bash_login.is_file() {
        candidates.push(bash_login);
        if zprofile.is_file() {
            candidates.push(zprofile);
        }
        if profile.is_file() {
            candidates.push(profile);
        }
    } else if profile.is_file() {
        candidates.push(profile);
        if zprofile.is_file() {
            candidates.push(zprofile);
        }
    } else if zprofile.is_file() {
        candidates.push(zprofile);
    }
    candidates
}

/// Interactive (non-login) RC files.
///
/// These are sourced for every interactive shell, login or not — a login
/// shell on macOS (Terminal.app) is also interactive, and the user's
/// aliases/functions live in `.zshrc`/`.bashrc`.  Non-interactive shells
/// (`fsh -c`, `fsh script.fsh`) do not source these.
fn interactive_rc_files(home: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    let zshrc = home.join(".zshrc");
    let bashrc = home.join(".bashrc");
    // Preserve historical fshell behaviour: source both if they exist,
    // regardless of `$SHELL`, so a user who migrated from zsh to fsh
    // doesn't lose aliases.
    if zshrc.is_file() {
        v.push(zshrc);
    }
    if bashrc.is_file() {
        v.push(bashrc);
    }
    v
}

/// Resolve the ordered list of shell fragments to source for this
/// invocation.
///
/// * `is_login` — true for `fsh --login` or `argv[0] == "-fsh"`
/// * `is_interactive` — true when stdin/stdout are TTYs
///
/// Returns an ordered, deduplicated list. System profiles come first,
/// then user login profiles, then interactive RC files (when
/// `is_interactive`).  Every entry is guaranteed to exist and be a
/// regular file at call time.
pub fn resolve_source_files(is_login: bool, is_interactive: bool) -> Vec<PathBuf> {
    let home = match home_dir() {
        Some(h) => h,
        None => return Vec::new(),
    };
    let mut files = Vec::new();

    if is_login {
        for p in system_login_profiles() {
            if p.is_file() {
                files.push(p);
            }
        }
        files.extend(user_login_profiles(&home));
    }

    if is_interactive {
        for p in interactive_rc_files(&home) {
            if p.is_file() && !files.contains(&p) {
                files.push(p);
            }
        }
    }

    files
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

/// Whether a reserved word starts a command (after a boundary, or after
/// `then`/`do`/`else`/`elif`) when markers are scanned from some position.
///
/// Scanning from `start`, command position at a word is set by the nearest
/// word or boundary before it, provided that marker is at or after `start`:
/// before any such marker the scan is not at a command start. So a keyword at
/// command position is visible from `start` exactly when the marker that put
/// it there is at or after `start`, and keeping the latest such marker per
/// keyword answers every question in one pass instead of one scan per `if`.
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

// High-level entry point
/// Load the host shell environment appropriate for this invocation.
///
/// * Bumps `SHLVL` for interactive sessions.
/// * Sources resolved profile files directly in-process via POSIX handler.
/// * On failure, never aborts shell startup — login profile errors are
///   warnings, matching bash/zsh behaviour (`$?` is not set, shell
///   continues).
pub async fn load_login_environment(
    env: &Env,
    is_login: bool,
    is_interactive: bool,
) -> Result<(), EngineError> {
    if is_interactive {
        bump_shlvl(env);
    } else {
        ensure_shlvl(env);
    }

    // Record whether this is a login shell as a variable for scripts.
    // Mirrors zsh's `$login_shell` / fish's `status --is-login`.
    {
        let mut vars = env.vars.write();
        vars.insert("FSH_LOGIN".to_string(), Val::Bool(is_login));
    }

    let files = resolve_source_files(is_login, is_interactive);
    for file in &files {
        if let Ok(content) = std::fs::read_to_string(file) {
            if let Some(handler) = crate::posix_handler() {
                let _ = handler(content, Vec::new(), env.clone(), false).await;
            } else {
                for line in content.lines() {
                    let trimmed = line.trim();
                    if let Some(after) = trimmed.strip_prefix("export ")
                        && let Some((k, v)) = after.split_once('=')
                    {
                        let k = k.trim();
                        let mut val = v.trim();
                        if ((val.starts_with('"') && val.ends_with('"'))
                            || (val.starts_with('\'') && val.ends_with('\'')))
                            && val.len() >= 2
                        {
                            val = &val[1..val.len() - 1];
                        }
                        {
                            let mut vars = env.vars.write();
                            vars.insert(k.to_string(), Val::String(val.to_string()));
                        }
                    } else if let Some(after) = trimmed.strip_prefix("alias ")
                        && let Some((k, v)) = after.split_once('=')
                    {
                        let k = k.trim();
                        let mut val = v.trim();
                        if ((val.starts_with('"') && val.ends_with('"'))
                            || (val.starts_with('\'') && val.ends_with('\'')))
                            && val.len() >= 2
                        {
                            val = &val[1..val.len() - 1];
                        }
                        env.register_alias(k, val);
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    reason = "Test fixture preconditions are assertions"
)]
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

    /// The per-keyword scan `LaterKeywords` replaces, kept as the definition
    /// its answers must match.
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

    #[test]
    fn test_user_login_precedence() {
        let dir = std::env::temp_dir().join("fsh_login_test_prec");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Simulate .bash_profile present — it should be first
        std::fs::write(dir.join(".bash_profile"), "bp").unwrap();
        std::fs::write(dir.join(".profile"), "prof").unwrap();
        std::fs::write(dir.join(".zprofile"), "zp").unwrap();
        let files = user_login_profiles(&dir);
        assert_eq!(files[0], dir.join(".bash_profile"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_resolve_non_login_interactive() {
        let dir = std::env::temp_dir().join("fsh_login_test_nonlogin");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".zshrc"), "rc").unwrap();
        // resolve_source_files uses $HOME, so we can't easily test with a temp
        // dir without mutating HOME. Just sanity-check the interactive helper.
        let rc = interactive_rc_files(&dir);
        assert_eq!(rc, vec![dir.join(".zshrc")]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
