// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::Env;
use crate::word::ExpandedWord;
use fshell_core::Val;

/// Expand command arguments, honouring each word's source quoting where known.
///
/// `words` runs parallel to `args`: a `None` entry means the argument has no
/// source word (a bare variable's value, say) and is passed as it is. A word
/// whose pattern characters are all quoted or escaped is data, not a pattern,
/// so it reaches argv untouched however pattern-like it looks — that is what
/// makes `'*.rs'` one literal argument instead of a file list.
pub fn expand_args_with_words(
    args: Vec<Val>,
    words: &[Option<ExpandedWord>],
    env: &Env,
) -> Result<Vec<Val>, String> {
    let nullglob = env.options.read().nullglob;
    let mut expanded_args = Vec::new();
    for (index, arg) in args.into_iter().enumerate() {
        // Only source text is pattern syntax: an argument that is a value
        // (`$x`, `$(cmd)`) or a word with no active pattern reaches argv as is.
        let Some(word) = words
            .get(index)
            .and_then(Option::as_ref)
            .filter(|word| word.needs_expansion())
        else {
            expanded_args.push(arg);
            continue;
        };
        let home = env.home_dir().to_string_lossy().into_owned();
        // Braces, then tilde, then pathnames, as a shell orders them. A word
        // whose pattern matches nothing, or has no wildcard, is its own text.
        for word in word.expand_braces() {
            let word = word.with_tilde(&home);
            let pattern = word.glob_pattern();
            let matches = if fshell_core::glob_utils::has_active_wildcard(&pattern) {
                expand_pattern(&pattern, env)?
            } else {
                Vec::new()
            };
            if !matches.is_empty() {
                expanded_args.extend(matches.into_iter().map(Val::String));
            } else if !(nullglob && fshell_core::glob_utils::has_active_wildcard(&pattern)) {
                expanded_args.push(Val::String(word.text()));
            }
        }
    }

    Ok(expanded_args)
}

/// The paths `pattern` matches, in the shell's order: relative to the working
/// directory when the pattern is, and none when nothing matches. Every
/// directory listed is checked against the shell's capabilities first.
pub fn expand_pattern(pattern: &str, env: &Env) -> Result<Vec<String>, String> {
    let nocaseglob = env.options.read().nocaseglob;
    let mut authorize = |path: &std::path::Path| {
        if env.pipeline_cancelled() {
            return Err("glob expansion cancelled".to_string());
        }
        env.enforce_capability("glob", crate::CapAction::ReadDir(env.resolve_path(path)))
            .map_err(|e| e.to_string())
    };
    let relative = !std::path::Path::new(pattern).is_absolute();
    let cwd = env.cwd();
    let matches = fshell_core::glob_utils::expand_glob_checked_at(
        pattern,
        true,
        nocaseglob,
        &cwd,
        &mut authorize,
    )?;
    Ok(matches
        .into_iter()
        .map(|path| {
            let trailing_separator = path.ends_with('/');
            let rendered = if relative {
                std::path::Path::new(&path)
                    .strip_prefix(&cwd)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or(path)
            } else {
                path
            };
            // `Path::strip_prefix` drops a trailing separator; the
            // pattern's `d*/` must keep producing `d1/ d2/`.
            if trailing_separator && !rendered.ends_with('/') {
                format!("{rendered}/")
            } else {
                rendered
            }
        })
        .collect())
}
