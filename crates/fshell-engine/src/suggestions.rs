// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use crate::{Env, PATH_CACHE, resolve_config_dir};
use fshell_core::Val;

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

/// The candidate nearest to what was typed, when one is near enough.
pub(crate) fn closest<'a>(
    typed: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> Option<String> {
    let target: Vec<char> = typed.chars().collect();
    let mut rows = Default::default();
    candidates
        .filter_map(|candidate| {
            distance_within(&target, candidate, MAX_SUGGESTION_DISTANCE, &mut rows)
                .map(|distance| (distance, candidate))
        })
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate.to_string())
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
    let mut best_cmd = None;
    let mut best_dist = usize::MAX;
    // Priority tiers: 0=builtins, 1=fns, 2=aliases, 3=PATH
    let mut best_priority: u8 = 4;
    let target: Vec<char> = name.chars().collect();
    let mut rows = Default::default();

    /// Update best candidate if `dist` is strictly better, or equal but from
    /// a higher-priority (lower number) category, or equal same-category but shorter name.
    fn update_best(
        candidate: &str,
        dist: usize,
        priority: u8,
        best_cmd: &mut Option<String>,
        best_dist: &mut usize,
        best_priority: &mut u8,
    ) {
        if dist < *best_dist || (dist == *best_dist && priority < *best_priority) {
            *best_dist = dist;
            *best_priority = priority;
            *best_cmd = Some(candidate.to_string());
        } else if dist == *best_dist
            && priority == *best_priority
            && let Some(ref best) = *best_cmd
            && candidate.len() < best.len()
        {
            *best_cmd = Some(candidate.to_string());
        }
    }

    // 1. Check builtins of either kind (priority 0)
    let builtin_count;
    {
        let sync_guard = env.builtins.read();
        let async_guard = env.async_builtins.read();
        builtin_count = sync_guard.len() + async_guard.len();
        for builtin in sync_guard.keys().chain(async_guard.keys()) {
            let Some(dist) = distance_within(&target, builtin, MAX_SUGGESTION_DISTANCE, &mut rows)
            else {
                continue;
            };
            update_best(
                builtin,
                dist,
                0,
                &mut best_cmd,
                &mut best_dist,
                &mut best_priority,
            );
        }
    }

    // 2. Check functions (priority 1)
    let fn_count;
    {
        let fns_guard = env.fns.read();
        fn_count = fns_guard.len();
        for func in fns_guard.keys() {
            let Some(dist) = distance_within(&target, func, MAX_SUGGESTION_DISTANCE, &mut rows)
            else {
                continue;
            };
            update_best(
                func,
                dist,
                1,
                &mut best_cmd,
                &mut best_dist,
                &mut best_priority,
            );
        }
    }
    {
        let posix_fns_guard = env.posix_fns.read();
        for func in posix_fns_guard.keys() {
            let Some(dist) = distance_within(&target, func, MAX_SUGGESTION_DISTANCE, &mut rows)
            else {
                continue;
            };
            update_best(
                func,
                dist,
                1,
                &mut best_cmd,
                &mut best_dist,
                &mut best_priority,
            );
        }
    }

    // 3. Check aliases (priority 2)
    let alias_count;
    {
        let reg_guard = env.aliases.read();
        alias_count = reg_guard.len();
        for alias_name in reg_guard.keys() {
            let Some(dist) =
                distance_within(&target, alias_name, MAX_SUGGESTION_DISTANCE, &mut rows)
            else {
                continue;
            };
            update_best(
                alias_name,
                dist,
                2,
                &mut best_cmd,
                &mut best_dist,
                &mut best_priority,
            );
        }
    }

    // 4. Check executables in PATH (priority 3; use the shell's env.PATH, falling back to global)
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
                let Some(dist) =
                    distance_within(&target, exe_name, MAX_SUGGESTION_DISTANCE, &mut rows)
                else {
                    continue;
                };
                update_best(
                    exe_name,
                    dist,
                    3,
                    &mut best_cmd,
                    &mut best_dist,
                    &mut best_priority,
                );
            }
        }
    }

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
            let digest = fshell_hash::fhash256(content.as_bytes());
            let hash_hex = fshell_hash::hex::encode(&digest);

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
