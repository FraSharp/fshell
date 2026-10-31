// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt};

#[derive(Debug, Default, Clone)]
pub struct GlobQualifiers {
    pub follow_symlinks: bool,
    pub file_types: Vec<char>, // '.', '/', '@', '*', '=', 'p', '%'
    pub size_filter: Option<(char, char, u64)>, // (op: '+', '-', '=', unit: 'b','k','m','g', value)
    pub mtime_filter: Option<(char, char, u64)>, // (op: '+', '-', '=', unit: 'd','h','m','w', value)
    pub sort_by: Option<String>,                 // "mtime", "size", "name"
    pub sort_asc: bool,
    pub range: Option<(usize, usize)>, // 1-based start and end indices
}

pub fn parse_glob_qualifiers(s: &str) -> Option<GlobQualifiers> {
    if s.is_empty() {
        return None;
    }
    let mut qual = GlobQualifiers::default();
    let mut chars = s.chars().peekable();

    // Check for follow symlinks '-'
    if chars.peek() == Some(&'-') {
        qual.follow_symlinks = true;
        chars.next();
    }

    while let Some(&c) = chars.peek() {
        match c {
            '.' | '/' | '@' | '*' | '=' | 'p' | '%' => {
                qual.file_types.push(c);
                chars.next();
            }
            'm' | 'c' | 'a' => {
                // Time qualifier: e.g. m-1, mh-3, m+5
                let _ = c;
                chars.next();
                let mut unit = 'd'; // default days
                if let Some(&u) = chars.peek() {
                    let is_unit = u == 'h' || u == 'm' || u == 'w' || u == 's';
                    if is_unit {
                        unit = u;
                        chars.next();
                    }
                }
                // Expect op: '+' or '-' or digit
                let op = match chars.peek() {
                    Some(&'+') => {
                        chars.next();
                        '+'
                    }
                    Some(&'-') => {
                        chars.next();
                        '-'
                    }
                    _ => '=',
                };
                // Read numeric value
                let mut val_str = String::new();
                while let Some(&digit) = chars.peek() {
                    if digit.is_ascii_digit() {
                        val_str.push(digit);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if let Ok(val) = val_str.parse::<u64>() {
                    qual.mtime_filter = Some((op, unit, val));
                } else {
                    return None;
                }
            }
            'L' => {
                // Size qualifier: e.g. Lk+100, Lm-5, L+10
                chars.next();
                let mut unit = 'b'; // default bytes
                if let Some(&u) = chars.peek() {
                    let is_unit = u == 'k' || u == 'm' || u == 'g';
                    if is_unit {
                        unit = u;
                        chars.next();
                    }
                }
                let op = match chars.peek() {
                    Some(&'+') => {
                        chars.next();
                        '+'
                    }
                    Some(&'-') => {
                        chars.next();
                        '-'
                    }
                    _ => '=',
                };
                let mut val_str = String::new();
                while let Some(&digit) = chars.peek() {
                    if digit.is_ascii_digit() {
                        val_str.push(digit);
                        chars.next();
                    } else {
                        break;
                    }
                }
                if let Ok(val) = val_str.parse::<u64>() {
                    qual.size_filter = Some((op, unit, val));
                } else {
                    return None;
                }
            }
            'o' => {
                // Sort qualifier: e.g. om, os, on
                chars.next();
                let sort_char = chars.next()?;
                match sort_char {
                    'm' => {
                        qual.sort_by = Some("mtime".to_string());
                        qual.sort_asc = false;
                    }
                    'M' => {
                        qual.sort_by = Some("mtime".to_string());
                        qual.sort_asc = true;
                    }
                    's' => {
                        qual.sort_by = Some("size".to_string());
                        qual.sort_asc = false;
                    }
                    'S' => {
                        qual.sort_by = Some("size".to_string());
                        qual.sort_asc = true;
                    }
                    'n' => {
                        qual.sort_by = Some("name".to_string());
                        qual.sort_asc = true;
                    }
                    'N' => {
                        qual.sort_by = Some("name".to_string());
                        qual.sort_asc = false;
                    }
                    _ => return None,
                }
            }
            '[' => {
                // Range qualifier: [N,M]
                chars.next();
                let mut range_str = String::new();
                while let Some(&rc) = chars.peek() {
                    if rc == ']' {
                        chars.next();
                        break;
                    }
                    range_str.push(rc);
                    chars.next();
                }
                if let Some((start_str, end_str)) = range_str.split_once(',') {
                    if let (Ok(s), Ok(e)) = (
                        start_str.trim().parse::<usize>(),
                        end_str.trim().parse::<usize>(),
                    ) {
                        qual.range = Some((s, e));
                    } else {
                        return None;
                    }
                } else {
                    return None;
                }
            }
            _ => {
                return None;
            }
        }
    }

    Some(qual)
}

fn apply_qualifiers(matches: Vec<String>, qual: &GlobQualifiers) -> Vec<String> {
    let mut path_meta_list = Vec::new();

    for path_str in matches {
        let path = std::path::Path::new(&path_str);

        let metadata_res = if qual.follow_symlinks {
            std::fs::metadata(path)
        } else {
            std::fs::symlink_metadata(path)
        };

        let metadata = match metadata_res {
            Ok(m) => m,
            Err(_) => continue,
        };

        // 1. File Type Filter
        if !qual.file_types.is_empty() {
            let mut matched_type = false;

            for &t in &qual.file_types {
                match t {
                    '.' if metadata.is_file() => {
                        matched_type = true;
                    }
                    '/' if metadata.is_dir() => {
                        matched_type = true;
                    }
                    '@' if metadata.file_type().is_symlink() => {
                        matched_type = true;
                    }
                    #[cfg(unix)]
                    '*' if metadata.is_file() && (metadata.mode() & 0o111) != 0 => {
                        matched_type = true;
                    }
                    #[cfg(not(unix))]
                    '*' if metadata.is_file() => {
                        matched_type = true;
                    }
                    #[cfg(unix)]
                    '=' if metadata.file_type().is_socket() => {
                        matched_type = true;
                    }
                    #[cfg(unix)]
                    'p' if metadata.file_type().is_fifo() => {
                        matched_type = true;
                    }
                    #[cfg(unix)]
                    '%' if metadata.file_type().is_block_device()
                        || metadata.file_type().is_char_device() =>
                    {
                        matched_type = true;
                    }
                    _ => {}
                }
            }
            if !matched_type {
                continue;
            }
        }

        // 2. Size Filter
        if let Some((op, unit, val)) = &qual.size_filter {
            let bytes = metadata.len();
            let unit_multiplier = match unit {
                'k' => 1024,
                'm' => 1024 * 1024,
                'g' => 1024 * 1024 * 1024,
                _ => 1,
            };
            let filter_bytes = val * unit_multiplier;
            let matched_size = match op {
                '+' => bytes > filter_bytes,
                '-' => bytes < filter_bytes,
                _ => bytes == filter_bytes,
            };
            if !matched_size {
                continue;
            }
        }

        // 3. Time Filter
        if let Some((op, unit, val)) = &qual.mtime_filter {
            let mtime_sec = if let Ok(modified) = metadata.modified() {
                if let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH) {
                    dur.as_secs() as i64
                } else {
                    0
                }
            } else {
                0
            };
            let now_sec = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            let age_sec = now_sec - mtime_sec;

            let unit_sec = match unit {
                'h' => 3600,
                'm' => 60,
                'w' => 7 * 24 * 3600,
                's' => 1,
                _ => 24 * 3600, // default days
            };
            let filter_sec = (*val as i64) * unit_sec;
            let matched_time = match op {
                '+' => age_sec > filter_sec,
                '-' => age_sec < filter_sec,
                _ => age_sec == filter_sec,
            };
            if !matched_time {
                continue;
            }
        }

        path_meta_list.push((path_str, metadata));
    }

    // 4. Sort
    if let Some(sort_field) = &qual.sort_by {
        match sort_field.as_str() {
            "mtime" => {
                path_meta_list.sort_by(|a, b| {
                    let a_sec =
                        a.1.modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                    let b_sec =
                        b.1.modified()
                            .ok()
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                    let ord = a_sec.cmp(&b_sec);
                    if qual.sort_asc { ord } else { ord.reverse() }
                });
            }
            "size" => {
                path_meta_list.sort_by(|a, b| {
                    let ord = a.1.len().cmp(&b.1.len());
                    if qual.sort_asc { ord } else { ord.reverse() }
                });
            }
            "name" => {
                path_meta_list.sort_by(|a, b| {
                    let ord = a.0.cmp(&b.0);
                    if qual.sort_asc { ord } else { ord.reverse() }
                });
            }
            _ => {}
        }
    }

    let mut result: Vec<String> = path_meta_list.into_iter().map(|item| item.0).collect();

    // 5. Range
    if let Some((start, end)) = qual.range {
        if start > 0 && start <= result.len() {
            let start_idx = start - 1;
            let end_idx = std::cmp::min(end, result.len());
            if start_idx < end_idx {
                result = result[start_idx..end_idx].to_vec();
            } else {
                result.clear();
            }
        } else {
            result.clear();
        }
    }

    result
}

pub fn expand_glob(pattern: &str) -> Vec<String> {
    expand_glob_with_options(pattern, false, false)
}

pub fn expand_glob_with_options(pattern: &str, nullglob: bool, nocaseglob: bool) -> Vec<String> {
    expand_glob_checked(pattern, nullglob, nocaseglob, &mut |_| Ok(())).unwrap_or_default()
}

/// Expand one path component at a time, authorizing directories before listing them.
/// Ordinary wildcards never trigger recursive walks; `**` does not follow symlinks.
pub fn expand_glob_checked(
    pattern: &str,
    nullglob: bool,
    nocaseglob: bool,
    authorize: &mut impl FnMut(&Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    expand_glob_impl(pattern, nullglob, nocaseglob, None, authorize)
}

/// Keep the physical cwd separate from pattern syntax. Metacharacters in a
/// directory name are data, never another part of a relative argument's glob.
pub fn expand_glob_checked_at(
    pattern: &str,
    nullglob: bool,
    nocaseglob: bool,
    cwd: &Path,
    authorize: &mut impl FnMut(&Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    expand_glob_impl(pattern, nullglob, nocaseglob, Some(cwd), authorize)
}

fn expand_glob_impl(
    pattern: &str,
    nullglob: bool,
    nocaseglob: bool,
    cwd: Option<&Path>,
    authorize: &mut impl FnMut(&Path) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    // Extended globs: prefer the DP matcher (linear, no regex backtracking);
    // its alternates are matched literally so "a.b" is literal, not wildcard.
    if let Some(ext_glob) = crate::extended_glob::ExtendedGlob::parse(pattern) {
        let base = determine_base_dir(pattern);
        let base = cwd.map_or_else(|| PathBuf::from(&base), |cwd| cwd.join(&base));
        let mut results: Vec<String> = Vec::new();
        authorize(&base)?;
        if let Ok(entries) = std::fs::read_dir(&base) {
            for entry in entries.filter_map(|e| e.ok()) {
                let name = entry.file_name().to_string_lossy().to_string();
                if ext_glob.matches(&name) {
                    results.push(entry.path().to_string_lossy().to_string());
                }
            }
        }
        results.sort();
        return Ok(results);
    }

    let mut clean_pattern = pattern.to_string();
    let mut qualifiers = None;

    if pattern.ends_with(')') {
        let paren_start_opt = pattern.rfind('(');
        if let Some(paren_start) = paren_start_opt {
            let qual_content = &pattern[paren_start + 1..pattern.len() - 1];
            if let Some(qual) = parse_glob_qualifiers(qual_content) {
                clean_pattern = pattern[..paren_start].to_string();
                qualifiers = Some(qual);
            }
        }
    }

    let normalized = normalize_shell_pattern(&clean_pattern);
    let mut raw_matches = if !has_active_wildcard(&normalized) {
        if qualifiers.is_some()
            || (clean_pattern.contains('\\') && clean_pattern.contains(['*', '?', '[']))
        {
            let literal = unescape_pattern(&normalized);
            let path = cwd.map_or_else(|| PathBuf::from(&literal), |cwd| cwd.join(&literal));
            if let Some(parent) = path.parent() {
                authorize(if parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    parent
                })?;
            }
            if path.symlink_metadata().is_ok() {
                vec![path.to_string_lossy().into_owned()]
            } else {
                vec![]
            }
        } else {
            return Ok(vec![clean_pattern]);
        }
    } else {
        let mut raw = Vec::new();
        let components: Vec<_> = normalized.split('/').filter(|c| !c.is_empty()).collect();
        let root = if clean_pattern.starts_with('/') {
            PathBuf::from("/")
        } else {
            cwd.map_or_else(PathBuf::new, Path::to_path_buf)
        };
        expand_components(&root, &components, nocaseglob, authorize, &mut raw)?;
        if clean_pattern.ends_with('/') {
            // The pattern names directories, and the shell keeps the trailing
            // separator in what it produces: `d*/` is `d1/ d2/`.
            raw.retain(|p| Path::new(p).is_dir());
            for path in &mut raw {
                path.push('/');
            }
        }
        raw
    };

    raw_matches.sort();
    raw_matches.dedup();
    let mut matches = if let Some(ref q) = qualifiers {
        apply_qualifiers(raw_matches, q)
    } else {
        raw_matches
    };

    if matches.is_empty() {
        Ok(if nullglob {
            vec![]
        } else {
            vec![pattern.to_string()]
        })
    } else {
        let should_sort = if let Some(ref q) = qualifiers {
            q.sort_by.is_none()
        } else {
            true
        };
        if should_sort {
            matches.sort();
        }
        matches.dedup();
        Ok(matches)
    }
}

fn expand_components(
    prefix: &Path,
    components: &[&str],
    nocase: bool,
    authorize: &mut impl FnMut(&Path) -> Result<(), String>,
    output: &mut Vec<String>,
) -> Result<(), String> {
    let Some((component, rest)) = components.split_first() else {
        if !prefix.as_os_str().is_empty() && prefix.symlink_metadata().is_ok() {
            output.push(prefix.to_string_lossy().into_owned());
        }
        return Ok(());
    };
    let dir = if prefix.as_os_str().is_empty() {
        Path::new(".")
    } else {
        prefix
    };
    if *component == "**" {
        expand_components(prefix, rest, nocase, authorize, output)?;
        authorize(dir)?;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if entry.file_name().as_encoded_bytes().starts_with(b".") {
                    continue;
                }
                let path = prefix.join(entry.file_name());
                if rest.is_empty() {
                    expand_components(&path, rest, nocase, authorize, output)?;
                }
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    expand_components(&path, components, nocase, authorize, output)?;
                }
            }
        }
    } else if !has_active_wildcard(component) && !nocase {
        expand_components(
            &prefix.join(unescape_pattern(component)),
            rest,
            nocase,
            authorize,
            output,
        )?;
    } else {
        authorize(dir)?;
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                if !component.starts_with('.')
                    && !component.starts_with("\\.")
                    && entry.file_name().as_encoded_bytes().starts_with(b".")
                {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                if crate::shell_glob::component_matches(component, &name, nocase) {
                    expand_components(
                        &prefix.join(entry.file_name()),
                        rest,
                        nocase,
                        authorize,
                        output,
                    )?;
                }
            }
        }
    }
    Ok(())
}

/// Shell patterns treat unterminated/empty bracket classes literally. Finder
/// predicates deliberately retain globset's stricter validation instead.
fn normalize_shell_pattern(pattern: &str) -> String {
    let chars: Vec<_> = pattern.chars().collect();
    let mut output = String::with_capacity(pattern.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' {
            output.push(chars[i]);
            i += 1;
            if i < chars.len() {
                output.push(chars[i]);
                i += 1;
            }
            continue;
        }
        if chars[i] == '[' {
            let mut end = i + 1;
            if end < chars.len() && matches!(chars[end], '!' | '^') {
                end += 1;
            }
            if end < chars.len() && chars[end] == ']' {
                end += 1;
            }
            while end < chars.len() && chars[end] != ']' && chars[end] != '/' {
                if chars[end] == '\\' && end + 1 < chars.len() {
                    end += 1;
                }
                end += 1;
            }
            if end < chars.len() && chars[end] == ']' {
                output.extend(&chars[i..=end]);
                i = end + 1;
                continue;
            }
            output.push('\\');
        }
        output.push(chars[i]);
        i += 1;
    }
    output
}

/// Whether a pattern has a wildcard that is not escaped.
pub fn has_active_wildcard(pattern: &str) -> bool {
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if matches!(c, '*' | '?' | '[') {
            return true;
        }
    }
    false
}

/// A pattern's text with its backslash escapes removed.
pub fn unescape_pattern(pattern: &str) -> String {
    let mut result = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        result.push(if c == '\\' {
            chars.next().unwrap_or(c)
        } else {
            c
        });
    }
    result
}

#[cfg(test)]
#[expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "Test fixture preconditions and failure assertions intentionally panic"
)]
mod tests {
    use super::*;

    #[test]
    fn cwd_metacharacters_do_not_enter_pattern_syntax() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("cwd[brackets]");
        std::fs::create_dir(&cwd).unwrap();
        std::fs::write(cwd.join("one.rs"), "").unwrap();
        assert_eq!(
            expand_glob_checked_at("*.rs", true, false, &cwd, &mut |_| Ok(())).unwrap(),
            [cwd.join("one.rs").to_string_lossy()]
        );
        assert!(
            expand_glob_checked_at(r"\*.rs", true, false, &cwd, &mut |_| Ok(()))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn malformed_classes_are_literals_without_filesystem_reads() {
        let result = expand_glob_checked(".users[].name", true, false, &mut |_| {
            panic!("literal performed directory I/O")
        })
        .unwrap();
        assert_eq!(result, [".users[].name"]);
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a[b.rs"), "").unwrap();
        assert_eq!(
            expand_glob(&format!("{}/a[*.rs", tmp.path().display())).len(),
            1
        );
    }

    #[test]
    fn component_wildcards_resolve_literal_suffixes() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["policy0", "policy4", ".policy8"] {
            std::fs::create_dir(tmp.path().join(name)).unwrap();
            std::fs::write(tmp.path().join(name).join("scaling_cur_freq"), "123").unwrap();
        }
        let pattern = format!("{}/policy*/scaling_cur_freq", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 2);
        assert!(matches.iter().all(|p| p.ends_with("scaling_cur_freq")));
    }

    #[test]
    fn recursive_globs_prune_hidden_directories_and_symlink_cycles() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("visible")).unwrap();
        std::fs::create_dir(tmp.path().join(".hidden")).unwrap();
        std::fs::write(tmp.path().join("visible/a.rs"), "").unwrap();
        std::fs::write(tmp.path().join(".hidden/leak.rs"), "").unwrap();
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("visible/cycle")).unwrap();
        let pattern = format!("{}/**/**/*.rs", tmp.path().display());
        assert_eq!(
            expand_glob(&pattern),
            vec![tmp.path().join("visible/a.rs").to_string_lossy()]
        );
    }

    #[test]
    fn checked_globs_authorize_each_directory() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("secret")).unwrap();
        std::fs::write(tmp.path().join("secret/value"), "").unwrap();
        let pattern = format!("{}/*/*", tmp.path().display());
        let result = expand_glob_checked(&pattern, true, false, &mut |path| {
            if path.ends_with("secret") {
                Err("denied".into())
            } else {
                Ok(())
            }
        });
        assert_eq!(result.unwrap_err(), "denied");
    }

    #[test]
    fn test_expand_glob_no_glob() {
        assert_eq!(expand_glob("hello"), vec!["hello"]);
    }

    #[test]
    fn test_expand_glob_flat() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.rs"), "").unwrap();
        std::fs::write(tmp.path().join("b.rs"), "").unwrap();
        std::fs::write(tmp.path().join("c.txt"), "").unwrap();
        let pattern = format!("{}/*.rs", tmp.path().display());
        let mut result = expand_glob(&pattern);
        result.sort();
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn test_expand_glob_recursive() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src/lex")).unwrap();
        std::fs::write(tmp.path().join("src/a.rs"), "").unwrap();
        std::fs::write(tmp.path().join("src/lex/parser.rs"), "").unwrap();
        std::fs::write(tmp.path().join("src/lex/tok.rs"), "").unwrap();
        std::fs::write(tmp.path().join("src/lex/readme.txt"), "").unwrap();
        let pattern = format!("{}/**/*.rs", tmp.path().display());
        let mut result = expand_glob(&pattern);
        result.sort();
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn test_expand_glob_no_matches() {
        assert_eq!(
            expand_glob("*.nonexistent12345"),
            vec!["*.nonexistent12345"]
        );
    }

    #[test]
    fn test_expand_braces_comma() {
        let result = expand_braces("{a,b,c}");
        assert_eq!(result, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_expand_braces_prefix() {
        let result = expand_braces("file.{txt,bak,log}");
        assert_eq!(result, vec!["file.txt", "file.bak", "file.log"]);
    }

    #[test]
    fn test_expand_braces_nested() {
        let result = expand_braces("{a,{b,c}}");
        assert_eq!(result, vec!["a", "b", "c"]);
    }

    #[test]
    fn test_expand_braces_no_brace() {
        let result = expand_braces("hello");
        assert_eq!(result, vec!["hello"]);
    }

    #[test]
    fn test_expand_braces_empty_content() {
        let result = expand_braces("{}");
        assert_eq!(result, vec!["{}"]);
    }

    #[test]
    fn test_brace_range_numeric() {
        let result = expand_braces("{1..5}");
        assert_eq!(result, vec!["1", "2", "3", "4", "5"]);
    }

    #[test]
    fn test_brace_range_alpha() {
        let result = expand_braces("{a..e}");
        assert_eq!(result, vec!["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn test_brace_range_reverse() {
        let result = expand_braces("{5..1}");
        assert_eq!(result, vec!["5", "4", "3", "2", "1"]);
    }

    #[test]
    fn test_expand_braces_multiple_braces() {
        let result = expand_braces("a{b,c}d{e,f}");
        assert_eq!(result, vec!["abde", "abdf", "acde", "acdf"]);
    }

    #[test]
    fn brace_ranges_step_pad_and_stop_at_the_integer_limits() {
        assert_eq!(expand_braces("{1..10..3}"), ["1", "4", "7", "10"]);
        assert_eq!(expand_braces("{01..03}"), ["01", "02", "03"]);
        assert_eq!(expand_braces("{a..e..2}"), ["a", "c", "e"]);
        assert_eq!(
            expand_braces("{9223372036854775806..9223372036854775807}"),
            ["9223372036854775806", "9223372036854775807"]
        );
        assert_eq!(expand_braces("{ab..zz}"), ["{ab..zz}"]);
        assert_eq!(expand_braces("'{a,b}'"), ["'{a,b}'"]);
    }

    #[test]
    fn test_expand_braces_with_path() {
        let result = expand_braces("src/{main,util}.rs");
        assert_eq!(result, vec!["src/main.rs", "src/util.rs"]);
    }

    #[test]
    fn test_parse_glob_qualifiers() {
        // Test type qualifiers
        let q = parse_glob_qualifiers(".").unwrap();
        assert_eq!(q.file_types, vec!['.']);
        assert!(!q.follow_symlinks);

        let q = parse_glob_qualifiers("-/").unwrap();
        assert_eq!(q.file_types, vec!['/']);
        assert!(q.follow_symlinks);

        // Test size qualifiers
        let q = parse_glob_qualifiers("Lk+100").unwrap();
        assert_eq!(q.size_filter, Some(('+', 'k', 100)));

        let q = parse_glob_qualifiers("Lm-5").unwrap();
        assert_eq!(q.size_filter, Some(('-', 'm', 5)));

        let q = parse_glob_qualifiers("L10").unwrap();
        assert_eq!(q.size_filter, Some(('=', 'b', 10)));

        // Test time qualifiers
        let q = parse_glob_qualifiers("mh-3").unwrap();
        assert_eq!(q.mtime_filter, Some(('-', 'h', 3)));

        let q = parse_glob_qualifiers("m+5").unwrap();
        assert_eq!(q.mtime_filter, Some(('+', 'd', 5)));

        // Test sort qualifiers
        let q = parse_glob_qualifiers("om").unwrap();
        assert_eq!(q.sort_by.as_deref(), Some("mtime"));
        assert!(!q.sort_asc);

        let q = parse_glob_qualifiers("oS").unwrap();
        assert_eq!(q.sort_by.as_deref(), Some("size"));
        assert!(q.sort_asc);

        // Test range
        let q = parse_glob_qualifiers("[1,3]").unwrap();
        assert_eq!(q.range, Some((1, 3)));

        // Invalid qualifiers
        assert!(parse_glob_qualifiers("xyz").is_none());
    }

    #[test]
    fn test_expand_glob_qualifiers_filtering() {
        let tmp = tempfile::tempdir().unwrap();
        let path_a = tmp.path().join("a.txt");
        let path_b = tmp.path().join("b.txt");
        let path_dir = tmp.path().join("subdir");

        std::fs::write(&path_a, "short").unwrap(); // 5 bytes
        std::fs::write(&path_b, "much longer content").unwrap(); // 19 bytes
        std::fs::create_dir(&path_dir).unwrap();

        // 1. Filter by file type '.' (files)
        let pattern = format!("{}/*(.)", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 2);
        assert!(matches.contains(&path_a.to_string_lossy().to_string()));
        assert!(matches.contains(&path_b.to_string_lossy().to_string()));

        // 2. Filter by file type '/' (directories)
        let pattern = format!("{}/*(/)", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0], path_dir.to_string_lossy().to_string());

        // 3. Filter by size '+' (greater than)
        let pattern = format!("{}/*(.L+10)", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0], path_b.to_string_lossy().to_string());

        // 4. Filter by size '-' (less than)
        let pattern = format!("{}/*(.L-10)", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0], path_a.to_string_lossy().to_string());

        // 5. Sort by size descending (os)
        let pattern = format!("{}/*(.os)", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 2);
        // "b.txt" (19 bytes) should be first, "a.txt" (5 bytes) second
        assert_eq!(matches[0], path_b.to_string_lossy().to_string());
        assert_eq!(matches[1], path_a.to_string_lossy().to_string());

        // 6. Sort by size ascending (oS)
        let pattern = format!("{}/*(.oS)", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0], path_a.to_string_lossy().to_string());
        assert_eq!(matches[1], path_b.to_string_lossy().to_string());

        // 7. Range [1,1] with sort size descending
        let pattern = format!("{}/*(.os[1,1])", tmp.path().display());
        let matches = expand_glob(&pattern);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0], path_b.to_string_lossy().to_string());
    }
}

pub fn determine_base_dir(pattern: &str) -> String {
    for (i, c) in pattern.char_indices() {
        if c == '*' || c == '?' || c == '[' {
            let prefix = &pattern[..i];
            if let Some(pos) = prefix.rfind('/') {
                let base = &pattern[..pos];
                return if base.is_empty() {
                    ".".to_string()
                } else {
                    base.to_string()
                };
            }
            return ".".to_string();
        }
    }
    ".".to_string()
}

/// Expand unquoted brace groups into the words they produce.
///
/// Brace expansion is textual and happens before every other expansion, so it
/// works on the raw source word. Quoted and escaped braces are literal. A group
/// expands only when it contains a top-level comma or a `..` range; `{word}`
/// stays as written. Prefixes, suffixes and nested groups compose as a
/// Cartesian product.
pub fn expand_braces(word: &str) -> Vec<String> {
    if !word.contains('{') {
        return vec![word.to_string()];
    }
    let chars: Vec<char> = word.chars().collect();
    let Some((prefix, alternatives, suffix)) = first_brace_group(&chars) else {
        return vec![word.to_string()];
    };
    let mut words = Vec::new();
    for alternative in alternatives {
        let candidate = format!("{prefix}{alternative}{suffix}");
        words.extend(expand_braces(&candidate));
    }
    words
}

/// The first expandable brace group as `(prefix, alternatives, suffix)`.
fn first_brace_group(chars: &[char]) -> Option<(String, Vec<String>, String)> {
    let mut index = 0usize;
    while index < chars.len() {
        match chars[index] {
            '\\' => {
                index += 2;
                continue;
            }
            '\'' => {
                index += 1;
                while index < chars.len() && chars[index] != '\'' {
                    index += 1;
                }
                index += 1;
                continue;
            }
            '"' => {
                index += 1;
                while index < chars.len() && chars[index] != '"' {
                    if chars[index] == '\\' {
                        index += 1;
                    }
                    index += 1;
                }
                index += 1;
                continue;
            }
            '{' => {}
            _ => {
                index += 1;
                continue;
            }
        }

        let start = index;
        let mut depth = 0usize;
        let mut end = None;
        let mut quote = None;
        let mut position = start;
        while position < chars.len() {
            let ch = chars[position];
            if let Some(active) = quote {
                if ch == '\\' && active == '"' {
                    position += 2;
                    continue;
                }
                if ch == active {
                    quote = None;
                }
                position += 1;
                continue;
            }
            match ch {
                '\\' => {
                    position += 2;
                    continue;
                }
                '\'' | '"' => quote = Some(ch),
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(position);
                        break;
                    }
                }
                _ => {}
            }
            position += 1;
        }
        let end = end?;
        let content: String = chars[start + 1..end].iter().collect();
        let alternatives = brace_alternatives(&content);
        if !alternatives.is_empty() {
            let prefix: String = chars[..start].iter().collect();
            let suffix: String = chars[end + 1..].iter().collect();
            return Some((prefix, alternatives, suffix));
        }
        index = end + 1;
    }
    None
}

fn brace_alternatives(content: &str) -> Vec<String> {
    let chars: Vec<char> = content.chars().collect();
    let mut depth = 0usize;
    let mut quote = None;
    let mut commas = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                index += 2;
                continue;
            }
            if ch == active {
                quote = None;
            }
            index += 1;
            continue;
        }
        match ch {
            '\\' => index += 2,
            '\'' | '"' => {
                quote = Some(ch);
                index += 1;
            }
            '{' => {
                depth += 1;
                index += 1;
            }
            '}' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            ',' if depth == 0 => {
                commas.push(index);
                index += 1;
            }
            _ => index += 1,
        }
    }
    if !commas.is_empty() {
        let mut alternatives = Vec::new();
        let mut start = 0usize;
        for comma in commas {
            alternatives.push(chars[start..comma].iter().collect());
            start = comma + 1;
        }
        alternatives.push(chars[start..].iter().collect());
        return alternatives;
    }
    brace_range(content)
}

/// The words a brace range such as `1..5`, `01..10..3` or `a..e` stands
/// for, or none when `content` is not a range.
pub fn brace_range(content: &str) -> Vec<String> {
    let parts: Vec<&str> = content.split("..").collect();
    if parts.len() != 2 && parts.len() != 3 {
        return Vec::new();
    }
    if parts.iter().any(|part| part.is_empty()) {
        return Vec::new();
    }
    let step = parts
        .get(2)
        .and_then(|part| part.parse::<i64>().ok())
        .unwrap_or(1);
    if step == 0 {
        return Vec::new();
    }

    if let (Ok(start), Ok(end)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) {
        let padded = parts[0].len() > 1 && parts[0].starts_with('0')
            || parts[1].len() > 1 && parts[1].starts_with('0');
        let width = parts[0].len().max(parts[1].len());
        let step = i64::try_from(step.unsigned_abs()).unwrap_or(i64::MAX);
        let ascending = start <= end;
        let mut values = Vec::new();
        let mut value = Some(start);
        // Stepping past either end of `i64` ends the range instead of wrapping.
        while let Some(current) = value.filter(|v| if ascending { *v <= end } else { *v >= end }) {
            values.push(if padded {
                format!("{current:0width$}")
            } else {
                current.to_string()
            });
            value = if ascending {
                current.checked_add(step)
            } else {
                current.checked_sub(step)
            };
        }
        return values;
    }

    let mut start_chars = parts[0].chars();
    let mut end_chars = parts[1].chars();
    if let (Some(start), None, Some(end), None) = (
        start_chars.next(),
        start_chars.next(),
        end_chars.next(),
        end_chars.next(),
    ) {
        let step = i64::try_from(step.unsigned_abs()).unwrap_or(i64::MAX);
        let start = start as i64;
        let end = end as i64;
        let mut values = Vec::new();
        let mut current = start;
        while (start <= end && current <= end) || (start > end && current >= end) {
            if let Some(ch) = char::from_u32(current as u32) {
                values.push(ch.to_string());
            }
            if start <= end {
                current = current.saturating_add(step);
            } else {
                current = current.saturating_sub(step);
            }
        }
        return values;
    }
    Vec::new()
}
