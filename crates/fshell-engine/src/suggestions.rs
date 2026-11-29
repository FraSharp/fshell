// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::{Env, PATH_CACHE, resolve_config_dir};
use fshell_core::Val;
use fshell_core::diagnostic::Diagnostic;
use fshell_core::span::Span;
use sha2::{Digest, Sha256};

/// The largest edit distance a suggestion may be from what was typed.
pub(crate) const MAX_SUGGESTION_DISTANCE: usize = 2;

/// The edit distance from `target` to `candidate` when it is at most `limit`,
/// counting an insertion, deletion, substitution or swap of two adjacent
/// characters as one edit (optimal string alignment), so the common typo
/// `gti` is one edit from `git`. Rows are reused across calls, and a
/// candidate whose length alone rules it out, or whose last two rows already
/// exceed the limit, stops early.
pub(crate) fn distance_within(
    target: &[char],
    candidate: &str,
    limit: usize,
    rows: &mut [Vec<usize>; 3],
) -> Option<usize> {
    let candidate: Vec<char> = candidate.chars().collect();
    if candidate.len().abs_diff(target.len()) > limit {
        return None;
    }
    let [before, previous, current] = rows;
    before.clear();
    previous.clear();
    previous.extend(0..=target.len());
    for (row, &c) in candidate.iter().enumerate() {
        current.clear();
        current.push(row + 1);
        for (column, &t) in target.iter().enumerate() {
            let mut distance = (previous[column] + usize::from(t != c))
                .min(previous[column + 1] + 1)
                .min(current[column] + 1);
            if row > 0 && column > 0 && c == target[column - 1] && candidate[row - 1] == t {
                distance = distance.min(before[column - 1] + 1);
            }
            current.push(distance);
        }
        // A later row is at least its predecessor's minimum, or the one
        // before that plus a swap.
        let exceeds = |values: &[usize], bound: usize| values.iter().all(|v| *v > bound);
        if exceeds(current, limit) && exceeds(previous, limit.saturating_sub(1)) {
            return None;
        }
        std::mem::swap(before, previous);
        std::mem::swap(previous, current);
    }
    previous
        .last()
        .copied()
        .filter(|distance| *distance <= limit)
}

/// What a candidate is, for the only tie that needs a rule: the user's own
/// definitions must never lose to a builtin or a program on `PATH` at the
/// same edit distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Tier {
    /// An alias, a native function or a POSIX function.
    User,
    /// A builtin of either kind.
    Builtin,
    /// An executable on `PATH`.
    Path,
}

/// The candidate nearest to what was typed, when one is near enough.
///
/// Candidates rank by edit distance, then `tier`, then a shorter name, then
/// lexicographic order, so equal-distance ties are decided the same way on
/// every run whatever order the candidates arrive in.
pub(crate) fn nearest<'a, T: Ord + Copy>(
    typed: &str,
    candidates: impl Iterator<Item = (&'a str, T)>,
) -> Option<String> {
    let target: Vec<char> = typed.chars().collect();
    let mut rows = Default::default();
    candidates
        .filter_map(|(candidate, tier)| {
            distance_within(&target, candidate, MAX_SUGGESTION_DISTANCE, &mut rows)
                .map(|distance| (tier, distance, candidate))
        })
        .min_by_key(|(tier, distance, candidate)| {
            (*distance, *tier, candidate.chars().count(), *candidate)
        })
        .map(|(_, _, candidate)| candidate.to_string())
}

/// The candidate nearest to what was typed, when one is near enough. A field
/// or a flag has no tiers: every candidate competes on distance alone.
pub(crate) fn closest<'a>(
    typed: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> Option<String> {
    nearest(typed, candidates.map(|candidate| (candidate, ())))
}

pub fn get_suggested_command(name: &str, env: &Env, env_path: Option<&str>) -> Option<String> {
    if std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1") {
        eprintln!(
            "[cnf_debug] {}:{}: get_suggested_command name={:?}",
            file!(),
            line!(),
            name
        );
    }
    let start = std::time::Instant::now();
    let mut candidates: Vec<(String, Tier)> = Vec::new();

    // 1. Builtins of either kind, except those the shell is told not to run.
    let builtin_count;
    {
        let disabled = env.options.read().disabled_builtins.clone();
        let sync_guard = env.builtins.read();
        let async_guard = env.async_builtins.read();
        let visible = sync_guard
            .keys()
            .chain(async_guard.keys())
            .filter(|builtin| !disabled.contains(*builtin));
        builtin_count = visible.clone().count();
        candidates.extend(visible.map(|builtin| (builtin.clone(), Tier::Builtin)));
    }

    // 2. Native and POSIX functions
    let fn_count;
    {
        let fns_guard = env.fns.read();
        fn_count = fns_guard.len();
        candidates.extend(
            fns_guard
                .keys()
                .map(|function| (function.clone(), Tier::User)),
        );
    }
    {
        let posix_fns_guard = env.posix_fns.read();
        candidates.extend(
            posix_fns_guard
                .keys()
                .map(|function| (function.clone(), Tier::User)),
        );
    }

    // 3. Aliases
    let alias_count;
    {
        let reg_guard = env.aliases.read();
        alias_count = reg_guard.len();
        candidates.extend(
            reg_guard
                .keys()
                .map(|alias_name| (alias_name.clone(), Tier::User)),
        );
    }

    // 4. Executables in PATH (use the shell's env.PATH, falling back to global)
    let mut path_checked = 0;
    let current_path = env_path
        .map(|p| p.to_string())
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();
    if !current_path.is_empty() {
        // Use existing cache only — never rebuild synchronously.
        // Freshness comes from fs-event invalidation plus TTL expiry with
        // background refresh; a miss here simply yields no PATH candidates.
        // Normalize like every other lookup: cache slots are keyed by the
        // normalized PATH, and comparing raw would silently miss whenever
        // relative or empty entries are present.
        let current_path = crate::eval::normalize_path_for_cwd(&current_path, &env.cwd());
        let first_char = name.chars().next();
        let cache_guard = PATH_CACHE.read();
        if let Some(cache) = cache_guard.get(current_path.as_str()) {
            for exe_name in cache.executables.keys() {
                if let Some(fc) = first_char
                    && exe_name.chars().next().map(|c| c.to_ascii_lowercase())
                        != Some(fc.to_ascii_lowercase())
                {
                    continue;
                }
                path_checked += 1;
                candidates.push((exe_name.clone(), Tier::Path));
            }
        }
    }

    let best_cmd = nearest(
        name,
        candidates
            .iter()
            .map(|(candidate, tier)| (candidate.as_str(), *tier)),
    );

    if std::env::var("FSH_CNF_DEBUG").as_deref() == Ok("1") {
        eprintln!(
            "[cnf_debug] {}:{}: done in {}us (builtins={}, fns={}, aliases={}, path_checked={}), result={:?}",
            file!(),
            line!(),
            start.elapsed().as_micros(),
            builtin_count,
            fn_count,
            alias_count,
            path_checked,
            best_cmd
        );
    }
    // A word the shell could not run is never its own correction.
    best_cmd.filter(|candidate| candidate != name)
}

/// The correction "did you mean" offers for a word the shell could not run.
///
/// Nothing when the user turned suggestions off, when the word is a path (a
/// path is a location, not a typo), or when no name is near enough.
pub(crate) fn suggested_command(env: &Env, name: &str) -> Option<String> {
    if !env.options.read().did_you_mean || name.contains('/') {
        return None;
    }
    get_suggested_command(name, env, shell_path(env).as_deref())
}

/// `diagnostic` offering `correction`, in the words every report words it.
pub(crate) fn with_correction(diagnostic: Diagnostic, correction: Option<&str>) -> Diagnostic {
    match correction {
        Some(correction) => diagnostic.with_suggestion(format!("`{correction}`")),
        None => diagnostic,
    }
}

/// The diagnostic for a command that names nothing runnable, carrying the
/// correction "did you mean" offers when there is one.
///
/// Every site that reports an unknown command starts here, so the correction
/// cannot be left out of one path.
pub fn command_not_found(name: &str, env: &Env, span: Option<Span>) -> Diagnostic {
    with_correction(
        Diagnostic::command_not_found(name, span),
        suggested_command(env, name).as_deref(),
    )
}

/// The PATH a candidate search reads: the variable's value whether or not it
/// is exported, as command dispatch reads it.
fn shell_path(env: &Env) -> Option<String> {
    let vars = env.vars.read();
    if let Some(Val::String(path)) = vars.get("PATH") {
        return Some(path.clone());
    }
    match vars.get("env") {
        Some(Val::Map(map)) => match map.get(&ustr::ustr("PATH")) {
            Some(Val::String(path)) => Some(path.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Whether the trust profile records `content` as the trusted text of the
/// script at `path`.
pub fn is_script_trusted(path: impl AsRef<std::path::Path>, content: &str) -> bool {
    let profile_path = match resolve_config_dir() {
        Some(d) => d.join("trust_profiles.json"),
        None => return false,
    };
    if let Ok(file_content) = std::fs::read_to_string(&profile_path) {
        #[derive(serde::Deserialize)]
        struct TrustData {
            trusted_hashes: std::collections::HashMap<String, String>,
        }
        if let Ok(data) = serde_json::from_str::<TrustData>(&file_content) {
            let hash_hex = hex::encode(Sha256::digest(content.as_bytes()));

            let path = path.as_ref();
            let canonical_path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            let canonical_path_str = canonical_path.to_string_lossy().to_string();

            if let Some(expected_hash) = data.trusted_hashes.get(&canonical_path_str) {
                return expected_hash.eq_ignore_ascii_case(&hash_hex);
            }
        }
    }
    false
}

pub fn parse_json_value(json: serde_json::Value) -> Val {
    json.into()
}
