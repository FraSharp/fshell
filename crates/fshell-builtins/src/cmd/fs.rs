// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::unnecessary_cast)]
use crate::error::BuiltinError;
use crate::utils::{
    change_dir_and_update_caps, check_read_file, expand_tilde_for_env, interpret_ansi_escapes,
    resolve_user_path, val_to_display_string,
};
use fshell_core::ShellError;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, FlagValue, Positional, Shadowing, Signature,
    Value, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use fshell_hash::{FxHashMap, FxHashSet};
use miette::SourceSpan;
use std::ffi::OsStr;
use std::io::{BufRead, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::Arc;

const PERMS: [(u32, char); 9] = [
    (libc::S_IRUSR as u32, 'r'),
    (libc::S_IWUSR as u32, 'w'),
    (libc::S_IXUSR as u32, 'x'),
    (libc::S_IRGRP as u32, 'r'),
    (libc::S_IWGRP as u32, 'w'),
    (libc::S_IXGRP as u32, 'x'),
    (libc::S_IROTH as u32, 'r'),
    (libc::S_IWOTH as u32, 'w'),
    (libc::S_IXOTH as u32, 'x'),
];

fn format_permissions_from_mode(mode: u32) -> String {
    PERMS
        .iter()
        .map(|(bit, ch)| if mode & bit != 0 { *ch } else { '-' })
        .collect()
}

enum LsParseResult {
    Help,
    List {
        config: fshell_ls::Config,
        path_args: Vec<String>,
        verbose: bool,
    },
}

fn parse_ls_args_to_rrls_config(args: &[Val], env: &Env) -> Result<LsParseResult, String> {
    let is_tty = fshell_engine::is_stdout_a_tty();

    let mut ls = LsArgs {
        sort: fshell_ls::SortMode::Name,
        reverse: false,
        color: is_tty,
        icons: false,
        tree: false,
        depth: None,
        exclude: Vec::new(),
        show_hidden: false,
        long: false,
        list_dirs: false,
        one_per_line: !is_tty,
        human: false,
        raw: false,
        inode: false,
        group_dirs: false,
        git: false,
        dereference: false,
        recursive: false,
        verbose: false,
    };
    let mut path_args: Vec<String> = Vec::new();
    let mut end_of_opts = false;

    let mut idx = 0;
    while idx < args.len() {
        let arg = &args[idx];
        let Val::String(s) = arg else {
            return Err("ls argument must be a string path".to_string());
        };
        idx += 1;

        if !end_of_opts && s == "--help" {
            return Ok(LsParseResult::Help);
        }

        if !end_of_opts && s == "--" {
            end_of_opts = true;
            continue;
        }

        if !end_of_opts && s.starts_with("--") && s.len() > 2 {
            let opt = &s[2..];
            if let Some(eq_pos) = opt.find('=') {
                let key = &opt[..eq_pos];
                let val = &opt[eq_pos + 1..];
                match key {
                    "sort" => match val {
                        "size" => ls.sort = fshell_ls::SortMode::Size,
                        "time" => ls.sort = fshell_ls::SortMode::Time,
                        _ => {
                            return Err(BuiltinError::InvalidArgument {
                                cmd: "ls".into(),
                                arg: format!("invalid sort type '{val}'"),
                                span: None,
                            }
                            .to_string());
                        }
                    },
                    "format" => match val {
                        "single-column" => ls.one_per_line = true,
                        _ => {
                            return Err(BuiltinError::InvalidArgument {
                                cmd: "ls".into(),
                                arg: format!("invalid format '{val}'"),
                                span: None,
                            }
                            .to_string());
                        }
                    },
                    "color" | "colour" => match val {
                        "always" | "yes" | "force" => ls.color = true,
                        "auto" | "tty" | "if-tty" => ls.color = is_tty,
                        "never" | "no" | "none" => ls.color = false,
                        _ => {
                            return Err(BuiltinError::InvalidArgument {
                                cmd: "ls".into(),
                                arg: format!("invalid argument '{val}' for --color"),
                                span: None,
                            }
                            .to_string());
                        }
                    },
                    "icons" => match val {
                        "always" | "yes" | "force" => ls.icons = true,
                        "auto" | "tty" | "if-tty" => ls.icons = is_tty,
                        "never" | "no" | "none" => ls.icons = false,
                        _ => {
                            return Err(BuiltinError::InvalidArgument {
                                cmd: "ls".into(),
                                arg: format!("invalid argument '{val}' for --icons"),
                                span: None,
                            }
                            .to_string());
                        }
                    },
                    "depth" => {
                        if let Ok(d) = val.parse::<usize>() {
                            ls.depth = Some(d);
                        } else {
                            return Err(BuiltinError::InvalidArgument {
                                cmd: "ls".into(),
                                arg: format!("invalid depth '{val}'"),
                                span: None,
                            }
                            .to_string());
                        }
                    }
                    "exclude" | "ignore" | "hide" => ls.exclude.push(val.to_string()),
                    _ => {
                        return Err(BuiltinError::InvalidArgument {
                            cmd: "ls".into(),
                            arg: format!("unknown option --{key}"),
                            span: None,
                        }
                        .to_string());
                    }
                }
            } else {
                match opt {
                    "all" => ls.show_hidden = true,
                    "list-dirs" => ls.list_dirs = true,
                    "long" => {
                        ls.long = true;
                        ls.verbose = true;
                    }
                    "human-readable" => ls.human = true,
                    "raw" => ls.raw = true,
                    "inode" => ls.inode = true,
                    "reverse" => ls.reverse = true,
                    "color" | "colour" => ls.color = true,
                    "tree" => ls.tree = true,
                    "depth" => {
                        if idx < args.len() {
                            if let Val::String(depth_str) = &args[idx] {
                                if let Ok(d) = depth_str.parse::<usize>() {
                                    ls.depth = Some(d);
                                    idx += 1;
                                } else {
                                    return Err(BuiltinError::InvalidArgument {
                                        cmd: "ls".into(),
                                        arg: format!("invalid depth '{depth_str}'"),
                                        span: None,
                                    }
                                    .to_string());
                                }
                            } else {
                                return Err("ls: --depth requires a string value".to_string());
                            }
                        } else {
                            return Err("ls: option '--depth' requires an argument".to_string());
                        }
                    }
                    "exclude" | "ignore" | "hide" => {
                        if idx < args.len() {
                            if let Val::String(pattern) = &args[idx] {
                                ls.exclude.push(pattern.clone());
                                idx += 1;
                            } else {
                                return Err(format!("ls: --{opt} requires a string value"));
                            }
                        } else {
                            return Err(format!("ls: option '--{opt}' requires an argument"));
                        }
                    }
                    "group-directories-first" => ls.group_dirs = true,
                    "icons" => ls.icons = true,
                    "git" => ls.git = true,
                    "dereference" => ls.dereference = true,
                    "recurse" | "recursive" => ls.recursive = true,
                    "verbose" => ls.verbose = true,
                    _ => {
                        return Err(BuiltinError::InvalidArgument {
                            cmd: "ls".into(),
                            arg: format!("unknown option --{opt}"),
                            span: None,
                        }
                        .to_string());
                    }
                }
            }
        } else if !end_of_opts && s.starts_with('-') && s.len() > 1 {
            for (byte_idx, ch) in s.char_indices().skip(1) {
                match ch {
                    'I' => {
                        let next_byte = byte_idx + ch.len_utf8();
                        if next_byte < s.len() {
                            ls.exclude.push(s[next_byte..].to_string());
                            break;
                        } else if idx < args.len() {
                            if let Val::String(pattern) = &args[idx] {
                                ls.exclude.push(pattern.clone());
                                idx += 1;
                                break;
                            } else {
                                return Err("ls: -I requires a string value".to_string());
                            }
                        } else {
                            return Err("ls: option requires an argument -- 'I'".to_string());
                        }
                    }
                    'a' => ls.show_hidden = true,
                    'd' => ls.list_dirs = true,
                    'l' => {
                        ls.long = true;
                        ls.verbose = true;
                    }
                    '1' => ls.one_per_line = true,
                    'h' => ls.human = true,
                    'i' => ls.inode = true,
                    'S' => ls.sort = fshell_ls::SortMode::Size,
                    't' => ls.sort = fshell_ls::SortMode::Time,
                    'r' => ls.reverse = true,
                    'L' => ls.dereference = true,
                    'R' => ls.recursive = true,
                    'v' => ls.verbose = true,
                    _ => {
                        return Err(BuiltinError::InvalidArgument {
                            cmd: "ls".into(),
                            arg: format!("unknown option -{ch}"),
                            span: None,
                        }
                        .to_string());
                    }
                }
            }
        } else {
            path_args.push(s.clone());
        }
    }

    let raw_path = if !path_args.is_empty() {
        resolve_user_path(&path_args[0], env)
    } else {
        env.cwd()
    };

    let config = fshell_ls::Config {
        path: raw_path,
        show_all: ls.show_hidden,
        list_dirs: ls.list_dirs,
        long_listing: ls.long,
        one_per_line: ls.one_per_line,
        human_readable: ls.human,
        raw: ls.raw,
        show_inode: ls.inode,
        sort_mode: ls.sort,
        reverse_sort: ls.reverse,
        use_color: ls.color,
        tree: ls.tree,
        tree_depth: ls.depth,
        tree_exclude: ls.exclude,
        group_directories_first: ls.group_dirs,
        show_icons: ls.icons,
        git: ls.git,
        dereference: ls.dereference,
        recursive: ls.recursive,
        verbose: ls.verbose,
    };

    Ok(LsParseResult::List {
        config,
        path_args,
        verbose: ls.verbose,
    })
}

struct LsArgs {
    sort: fshell_ls::SortMode,
    reverse: bool,
    color: bool,
    icons: bool,
    tree: bool,
    depth: Option<usize>,
    exclude: Vec<String>,
    show_hidden: bool,
    long: bool,
    list_dirs: bool,
    one_per_line: bool,
    human: bool,
    raw: bool,
    inode: bool,
    group_dirs: bool,
    git: bool,
    dereference: bool,
    recursive: bool,
    verbose: bool,
}

fn fileinfo_to_val_map(
    info: &fshell_ls::FileInfo,
    arena: &[u8],
    verbose: bool,
    raw: bool,
) -> fshell_core::FxIndexMap<ustr::Ustr, Val> {
    let name_bytes = info
        .entry
        .range(arena.len())
        .and_then(|range| arena.get(range))
        .unwrap_or_default();
    let name_str = String::from_utf8_lossy(name_bytes);

    let is_dir = info.entry.is_dir();
    let mut map = fshell_core::FxIndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
    map.insert(ustr::ustr("name"), Val::String(name_str.into_owned()));
    map.insert(
        ustr::ustr("type"),
        Val::String(if is_dir {
            "dir".to_string()
        } else {
            "file".to_string()
        }),
    );

    let mut is_exec = false;
    let mut is_link = false;

    if let Some(ref meta) = info.metadata {
        is_exec = (meta.mode & ((libc::S_IXUSR | libc::S_IXGRP | libc::S_IXOTH) as u32)) != 0;
        is_link = (meta.mode & (libc::S_IFMT as u32)) == (libc::S_IFLNK as u32);

        if raw {
            map.insert(ustr::ustr("size"), Val::String(meta.size.to_string()));
        } else {
            map.insert(ustr::ustr("size"), Val::Int(meta.size as i64));
        }
        if let Some(dt) = chrono::DateTime::from_timestamp(meta.mtime, 0) {
            map.insert(ustr::ustr("last_modified"), Val::DateTime(dt));
        }
        if verbose {
            map.insert(
                ustr::ustr("permissions"),
                Val::String(format_permissions_from_mode(meta.mode)),
            );
        }

        let status = meta.git_status.map(|status| match status {
            fshell_ls::GitStatus::Clean => "clean",
            fshell_ls::GitStatus::Modified => "modified",
            fshell_ls::GitStatus::New => "new",
            fshell_ls::GitStatus::Deleted => "deleted",
            fshell_ls::GitStatus::Renamed => "renamed",
            fshell_ls::GitStatus::Ignored => "ignored",
            fshell_ls::GitStatus::Untracked => "untracked",
            fshell_ls::GitStatus::Conflicted => "conflicted",
        });
        map.insert(
            ustr::ustr("git_status"),
            status.map_or(Val::Null, |status| Val::String(status.to_string())),
        );
    } else {
        map.insert(ustr::ustr("size"), Val::Int(0));
    }

    map.insert(ustr::ustr("is_executable"), Val::Bool(is_exec));
    map.insert(ustr::ustr("is_symlink"), Val::Bool(is_link));

    map
}

fn canonicalize_cached(
    path: &std::path::Path,
    cache: &mut FxHashMap<std::path::PathBuf, std::path::PathBuf>,
) -> std::path::PathBuf {
    cache
        .entry(path.to_path_buf())
        .or_insert_with(|| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
        .clone()
}

fn do_recursive_walk(
    initial: &fshell_ls::ListResult,
    config: &fshell_ls::Config,
    env: &Env,
    root: &std::path::Path,
    canonical_cache: &mut FxHashMap<std::path::PathBuf, std::path::PathBuf>,
    git_status_cache: &mut fshell_ls::scan::GitStatusCache,
) -> Result<(Vec<fshell_ls::FileInfo>, Vec<u8>), String> {
    let mut visited = FxHashSet::default();
    visited.insert(canonicalize_cached(root, canonical_cache));

    fn is_dir_entry(
        entry: &fshell_ls::FileInfo,
        arena: &[u8],
        base: &std::path::Path,
    ) -> Result<Option<std::path::PathBuf>, String> {
        if entry.entry.is_dir() {
            let range = entry.entry.range(arena.len()).ok_or_else(|| {
                "ls: invalid directory entry range while walking recursively".to_owned()
            })?;
            let name = arena.get(range).ok_or_else(|| {
                "ls: invalid directory entry range while walking recursively".to_owned()
            })?;
            Ok(Some(base.join(OsStr::from_bytes(name))))
        } else {
            Ok(None)
        }
    }

    let mut dirs_to_visit = Vec::new();
    for entry in &initial.entries {
        if let Some(path) = is_dir_entry(entry, &initial.arena, root)? {
            dirs_to_visit.push(path);
        }
    }

    let mut entries = initial.entries.clone();
    let mut arena = initial.arena.clone();

    while let Some(dir) = dirs_to_visit.pop() {
        let canonical = canonicalize_cached(&dir, canonical_cache);
        if visited.contains(&canonical) {
            continue;
        }

        let mut sub_config = config.clone();
        sub_config.path = dir.clone();

        let allowed = env.may_read_dir(&sub_config.path);
        if allowed {
            visited.insert(canonical);
            let sub_result =
                fshell_ls::list_dir_with_git_status_cache(&sub_config, git_status_cache)
                    .map_err(|err| format!("{}: {err}", sub_config.path.display()))?;
            for entry in &sub_result.entries {
                if let Some(subdir_path) = is_dir_entry(entry, &sub_result.arena, &dir)? {
                    dirs_to_visit.push(subdir_path);
                }
            }
            for entry in sub_result.entries {
                let Some(range) = entry.entry.range(sub_result.arena.len()) else {
                    return Err("ls: invalid entry range while walking recursively".into());
                };
                let name = sub_result
                    .arena
                    .get(range)
                    .ok_or("ls: invalid entry range while walking recursively")?;
                let full_entry_path = dir.join(OsStr::from_bytes(name));
                let rel_path = full_entry_path
                    .strip_prefix(root)
                    .unwrap_or(&full_entry_path)
                    .as_os_str()
                    .as_bytes();
                let offset = arena.len();
                arena.extend_from_slice(rel_path);
                let mut entry_clone = entry.clone();
                entry_clone.entry =
                    fshell_ls::Entry::new(offset, rel_path.len(), entry.entry.is_dir());
                entries.push(entry_clone);
            }
        }
    }

    Ok((entries, arena))
}

pub fn ls_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    fshell_core::debug_log!(
        "ls_builtin called, is_captured={}, is_last_stage={}",
        env.is_captured,
        env.is_last_stage
    );
    // 1. Parse flags into rrls Config and collect path arguments
    let (mut config, path_args, verbose) = match parse_ls_args_to_rrls_config(&args, env)? {
        LsParseResult::Help => {
            let topic = crate::help::find_topic("ls")
                .ok_or_else(|| ShellError::new(ErrorCode::General, "ls: help is unavailable"))?;
            let color = env.options.read().error_color;
            let text = crate::help::render_full(topic, color);

            if !env.is_captured && env.is_last_stage {
                print!("{text}");
            } else {
                tokio::spawn(async move {
                    let _ = tx
                        .send(PipelinePayload::Data(Arc::new(Val::String(text))))
                        .await;
                });
            }
            return Ok(());
        }
        LsParseResult::List {
            config,
            path_args,
            verbose,
        } => (config, path_args, verbose),
    };

    // Set theme colors for fshell-ls
    let theme = env.active_theme();
    let (d_r, d_g, d_b) = theme.completions.header_directory.to_rgb();
    let (l_r, l_g, l_b) = theme.completions.header_flag.to_rgb();
    let (e_r, e_g, e_b) = theme.completions.header_command.to_rgb();
    fshell_ls::colors::set_colors(
        &format!("\x1b[38;2;{};{};{}m", d_r, d_g, d_b),
        &format!("\x1b[38;2;{};{};{}m", l_r, l_g, l_b),
        &format!("\x1b[38;2;{};{};{}m", e_r, e_g, e_b),
    );

    // Records carry size, mode, mtime and git status, so collect them all when
    // the output feeds a pipeline rather than the terminal.
    if env.is_captured || !env.is_last_stage {
        config.verbose = true;
        config.git = true;
    }

    // Tree mode requires recursive scanning to build the full directory tree
    if config.tree {
        config.recursive = true;
    }

    // Collect all target paths (expand tilde for each and resolve relative against env.cwd())
    let targets: Vec<std::path::PathBuf> = if !path_args.is_empty() {
        path_args
            .iter()
            .map(|p| resolve_user_path(p, env))
            .collect()
    } else {
        vec![env.cwd()]
    };

    // Direct output mode:
    // If we are executing a pipeline and this is the last stage
    // and the output is not captured (e.g. redirected or written to stdout),
    // render directly to avoid pipeline allocation overhead.
    if !env.is_captured && env.is_last_stage {
        fshell_core::debug_log!("ls_builtin: direct output mode");
        for target in &targets {
            let mut t_config = config.clone();
            t_config.path = target.clone();
            env.track_read(t_config.path.clone());
            env.enforce_capability("ls", CapAction::ReadDir(t_config.path.clone()))?;

            if targets.len() > 1 {
                println!(
                    "{}:",
                    fshell_ls::utils::escape_name(target.as_os_str().as_bytes())
                );
            }

            if config.recursive && !config.tree {
                let mut git_status_cache = fshell_ls::scan::GitStatusCache::default();
                let mut paths = vec![t_config.path.clone()];
                let mut is_first = true;
                while let Some(current_path) = paths.pop() {
                    if env.pipeline_cancelled() {
                        break;
                    }
                    if !env.may_read_dir(&current_path) {
                        continue;
                    }

                    let mut sub_config = t_config.clone();
                    sub_config.path = current_path.clone();

                    let sub_result = fshell_ls::list_dir_with_git_status_cache(
                        &sub_config,
                        &mut git_status_cache,
                    )
                    .map_err(|e| format!("{}: {e}", sub_config.path.display()))?;
                    if !is_first {
                        println!();
                    }
                    is_first = false;
                    println!(
                        "{}:",
                        fshell_ls::utils::escape_name(current_path.as_os_str().as_bytes())
                    );

                    fshell_ls::render(
                        &sub_result,
                        &sub_config,
                        |p| env.may_read_dir(p),
                        || env.pipeline_cancelled(),
                    )
                    .map_err(|e| format!("{}: {e}", sub_config.path.display()))?;

                    let mut subdirs = Vec::new();
                    for entry in &sub_result.entries {
                        if entry.entry.is_dir() {
                            let range = entry.entry.range(sub_result.arena.len()).ok_or(
                                "ls: invalid directory entry range while walking recursively",
                            )?;
                            let name = sub_result.arena.get(range).ok_or(
                                "ls: invalid directory entry range while walking recursively",
                            )?;
                            subdirs.push(current_path.join(OsStr::from_bytes(name)));
                        }
                    }
                    subdirs.reverse();
                    paths.extend(subdirs);
                }
            } else {
                let all_entries = fshell_ls::list_dir(&t_config)
                    .map_err(|e| format!("{}: {}", t_config.path.display(), e))?;
                fshell_ls::render(
                    &all_entries,
                    &t_config,
                    |p| env.may_read_dir(p),
                    || env.pipeline_cancelled(),
                )
                .map_err(|e| format!("{}: {}", t_config.path.display(), e))?;
            }
        }
        drop(tx);
        return Ok(());
    }

    // Tree pipeline mode: if tree mode is active and the output is captured
    // or not the last stage, render the tree to a buffer and emit its lines.
    if config.tree {
        let mut buf = Vec::new();
        for target in &targets {
            let mut t_config = config.clone();
            t_config.path = target.clone();
            env.track_read(t_config.path.clone());
            env.enforce_capability("ls", CapAction::ReadDir(t_config.path.clone()))?;

            if targets.len() > 1 {
                buf.extend_from_slice(
                    format!(
                        "{}:\n",
                        fshell_ls::utils::escape_name(target.as_os_str().as_bytes())
                    )
                    .as_bytes(),
                );
            }

            fshell_ls::tree::render_tree(
                &t_config,
                &mut buf,
                |p| env.may_read_dir(p),
                || env.pipeline_cancelled(),
            )
            .map_err(|e| format!("{}: {}", t_config.path.display(), e))?;
        }

        let lines: Vec<String> = String::from_utf8_lossy(&buf)
            .lines()
            .map(|s| s.to_string())
            .collect();

        let tx_clone = tx.clone();
        tokio::spawn(async move {
            for line in lines {
                let payload = PipelinePayload::Data(Arc::new(Val::String(line)));
                if tx_clone.send(payload).await.is_err() {
                    break;
                }
            }
        });

        return Ok(());
    }

    // Structured output mode: emit Val::Map rows through the pipeline.
    // Each target path is scanned independently; entries from different
    // paths keep their original arena so name offsets remain valid.
    for target in targets {
        let mut t_config = config.clone();
        t_config.path = target.clone();
        env.track_read(t_config.path.clone());
        env.enforce_capability("ls", CapAction::ReadDir(t_config.path.clone()))?;

        let mut git_status_cache = fshell_ls::scan::GitStatusCache::default();
        let result = if config.recursive {
            fshell_ls::list_dir_with_git_status_cache(&t_config, &mut git_status_cache)
        } else {
            fshell_ls::list_dir(&t_config)
        }
        .map_err(|e| format!("{}: {}", t_config.path.display(), e))?;
        let do_raw = config.raw;

        if config.recursive {
            let mut canonical_cache = FxHashMap::default();
            let walk = do_recursive_walk(
                &result,
                &t_config,
                env,
                &t_config.path,
                &mut canonical_cache,
                &mut git_status_cache,
            )?;
            let entries_local = walk.0;
            let arena_local = walk.1;
            let tx_clone = tx.clone();
            tokio::spawn(async move {
                for info in &entries_local {
                    let map = fileinfo_to_val_map(info, &arena_local, verbose, do_raw);
                    let payload = PipelinePayload::Data(std::sync::Arc::new(Val::Map(map)));
                    if tx_clone.send(payload).await.is_err() {
                        break;
                    }
                }
            });
        } else {
            let entries_local = result.entries;
            let arena_local = result.arena;
            let tx_clone = tx.clone();
            tokio::spawn(async move {
                for info in &entries_local {
                    let map = fileinfo_to_val_map(info, &arena_local, verbose, do_raw);
                    let payload = PipelinePayload::Data(Arc::new(Val::Map(map)));
                    if tx_clone.send(payload).await.is_err() {
                        break;
                    }
                }
            });
        }
    }

    Ok(())
}

fn cd_change_dir(target: &std::path::Path, env: &Env) -> Result<(), ShellError> {
    let prev_dir = Some(env.cwd().to_string_lossy().to_string());
    change_dir_and_update_caps(target, env)?;
    let _ = crate::cmd::frecency::log_frecency_visit(target);
    let autopushd = env.options.read().autopushd;
    if autopushd && let Some(prev) = prev_dir {
        let mut vars = env.vars.write();
        let mut stack = match vars.get("DIRSTACK") {
            Some(Val::List(list)) => list.clone(),
            _ => Vec::new(),
        };
        stack.insert(0, Val::String(prev));
        vars.insert("DIRSTACK".to_string(), Val::List(stack));
    }
    Ok(())
}

const DIRECTORY: Positional = Positional {
    name: "DIRECTORY",
    kind: ValueKind::Path,
    description: "",
    required: false,
};

pub static CD: CommandSpec = CommandSpec {
    name: "cd",
    aliases: &[],
    summary: "Change the working directory",
    description: "Changes to DIRECTORY, or to your home directory without one; `-` \
        changes back to `$OLDPWD` and prints it. With `cdable_vars` set, a \
        DIRECTORY that does not exist may name a variable holding the path. Each \
        change updates `$PWD` and `$OLDPWD`, is recorded for `z`, and with \
        `autopushd` set pushes the previous directory onto the stack.",
    signature: Signature {
        positionals: &[DIRECTORY],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "cd ~/src",
            explanation: "Change to the src directory under your home.",
        },
        Example {
            input: "cd -",
            explanation: "Return to the previous directory.",
        },
    ],
    related: &["z", "pushd", "pwd"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn cd_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let raw_path = match args.operand("DIRECTORY").map(Val::to_text) {
        Some(s) => {
            let expanded = expand_tilde_for_env(&s, env);
            let cdable = !expanded.exists() && env.options.read().cdable_vars;
            match env.vars.read().get(&s) {
                Some(Val::String(var_val)) if cdable => expand_tilde_for_env(var_val, env),
                _ => expanded,
            }
        }
        None => env.home_dir(),
    };

    if raw_path.to_str() == Some("-") {
        let oldpwd = match env.vars.read().get("OLDPWD") {
            Some(Val::String(path)) => PathBuf::from(path),
            Some(value) => PathBuf::from(value.to_text()),
            None => return Err("cd: OLDPWD not set".to_string().into()),
        };
        let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(
            oldpwd.display().to_string(),
        ))));
        cd_change_dir(&oldpwd, env)?;
        drop(tx);
        return Ok(());
    }

    let resolved_raw = if raw_path.is_relative() {
        env.cwd().join(&raw_path)
    } else {
        raw_path.clone()
    };

    let target_path = std::fs::canonicalize(&resolved_raw).map_err(|e| BuiltinError::IoError {
        cmd: "cd".into(),
        message: format!("invalid path {raw_path:?}: {e}"),
        span,
    })?;

    cd_change_dir(&target_path, env)?;
    drop(tx);
    Ok(())
}

pub static PUSHD: CommandSpec = CommandSpec {
    name: "pushd",
    aliases: &[],
    summary: "Change directory, remembering the current one",
    description: "Pushes the working directory onto the directory stack and changes \
        to DIRECTORY. Without one it swaps the working directory with the top of \
        the stack. Prints the stack afterwards, the working directory first.",
    signature: Signature {
        positionals: &[DIRECTORY],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "pushd /tmp",
        explanation: "Change to /tmp; `popd` returns here.",
    }],
    related: &["popd", "dirs", "cd"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn pushd_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let mut vars = env.vars.write();

    let mut stack = match vars.get("DIRSTACK") {
        Some(Val::List(list)) => list.clone(),
        _ => Vec::new(),
    };

    let current_dir = env.cwd();

    if let Some(target_arg) = args.operand("DIRECTORY").map(Val::to_text) {
        let target = std::fs::canonicalize(resolve_user_path(&target_arg, env))
            .map_err(|e| format!("pushd: {}: {}", target_arg, e))?;

        stack.insert(0, Val::String(current_dir.to_string_lossy().to_string()));
        vars.insert("DIRSTACK".to_string(), Val::List(stack));
        drop(vars);

        change_dir_and_update_caps(&target, env)?;
        let _ = crate::cmd::frecency::log_frecency_visit(&target);
    } else {
        if stack.is_empty() {
            return Err("pushd: directory stack empty".to_string().into());
        }
        let top_val = stack.remove(0);
        let top_str = match &top_val {
            Val::String(s) => s.clone(),
            _ => {
                return Err(ShellError::new(
                    ErrorCode::InvalidArgument,
                    "pushd: invalid entry in stack",
                )
                .maybe_with_span(span));
            }
        };
        let target = env.resolve_path(top_str);

        stack.insert(0, Val::String(current_dir.to_string_lossy().to_string()));
        vars.insert("DIRSTACK".to_string(), Val::List(stack));
        drop(vars);

        change_dir_and_update_caps(&target, env)?;
        let _ = crate::cmd::frecency::log_frecency_visit(&target);
    }

    send_dir_stack(env, &tx)?;
    drop(tx);
    Ok(())
}

pub static POPD: CommandSpec = CommandSpec {
    name: "popd",
    aliases: &[],
    summary: "Return to the directory on top of the stack",
    description: "Removes the top of the directory stack and changes to it, then \
        prints the stack, the working directory first.",
    signature: Signature::NONE,
    examples: &[Example {
        input: "pushd /tmp; popd",
        explanation: "Visit /tmp and come back.",
    }],
    related: &["pushd", "dirs"],
    contract: Contract::NONE,
};

pub fn popd_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let mut vars = env.vars.write();

    let mut stack = match vars.get("DIRSTACK") {
        Some(Val::List(list)) => list.clone(),
        _ => Vec::new(),
    };

    if stack.is_empty() {
        return Err("popd: directory stack empty".to_string().into());
    }

    let top_val = stack.remove(0);
    let top_str = match &top_val {
        Val::String(s) => s.clone(),
        _ => {
            return Err(ShellError::new(
                ErrorCode::InvalidArgument,
                "popd: invalid entry in stack",
            )
            .maybe_with_span(span));
        }
    };
    let target = env.resolve_path(top_str);

    vars.insert("DIRSTACK".to_string(), Val::List(stack));
    drop(vars);

    change_dir_and_update_caps(&target, env)?;
    let _ = crate::cmd::frecency::log_frecency_visit(&target);

    send_dir_stack(env, &tx)?;
    drop(tx);
    Ok(())
}

pub static DIRS: CommandSpec = CommandSpec {
    name: "dirs",
    aliases: &[],
    summary: "Print the directory stack",
    description: "Prints the working directory followed by the directory stack on \
        one line, or with `-v` one numbered entry per line.",
    signature: Signature {
        flags: &[Flag::switch(
            "verbose",
            Some('v'),
            None,
            "One entry per line, numbered from 0",
        )],
        ..Signature::NONE
    },
    examples: &[Example {
        input: "dirs -v",
        explanation: "The stack with the index of each entry.",
    }],
    related: &["pushd", "popd"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn dirs_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let verbose = args.flag("verbose");

    let vars = env.vars.read();
    let stack = match vars.get("DIRSTACK") {
        Some(Val::List(list)) => list.clone(),
        _ => Vec::new(),
    };

    let current_dir = env.cwd().to_string_lossy().to_string();

    if verbose {
        let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
            " 0  {}",
            current_dir
        )))));
        for (idx, item) in stack.iter().enumerate() {
            if let Val::String(s) = item {
                let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(format!(
                    " {}  {}",
                    idx + 1,
                    s
                )))));
            }
        }
    } else {
        let mut output = current_dir.clone();
        for item in &stack {
            if let Val::String(s) = item {
                output.push(' ');
                output.push_str(s);
            }
        }
        let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(output))));
    }

    drop(tx);
    Ok(())
}

fn send_dir_stack(env: &Env, tx: &PipeSender) -> Result<(), ShellError> {
    let vars = env.vars.read();
    let stack = match vars.get("DIRSTACK") {
        Some(Val::List(list)) => list.clone(),
        _ => Vec::new(),
    };
    let current_dir = env.cwd().to_string_lossy().to_string();

    let mut output = current_dir;
    for item in &stack {
        if let Val::String(s) = item {
            output.push(' ');
            output.push_str(s);
        }
    }
    let _ = tx.try_send(PipelinePayload::Data(Arc::new(Val::String(output))));
    Ok(())
}

fn split_multiline_payload(payload: &PipelinePayload) -> Vec<PipelinePayload> {
    if let PipelinePayload::Data(val_arc) = payload
        && let Val::String(s) = val_arc.as_ref()
        && s.contains('\n')
    {
        return s
            .lines()
            .map(|line| PipelinePayload::Data(Arc::new(Val::String(line.to_string()))))
            .collect();
    }
    if matches!(payload, PipelinePayload::Bytes(_)) {
        return split_bytes_lines(payload);
    }
    vec![payload.clone()]
}

/// Splits a raw byte payload into newline-delimited payloads. The terminator is
/// dropped (along with a preceding `\r`), so `head`/`tail`/`uniq` treat a byte
/// stream line-by-line instead of as one opaque item. Payloads without a
/// newline are returned unchanged.
fn split_bytes_lines(payload: &PipelinePayload) -> Vec<PipelinePayload> {
    let PipelinePayload::Bytes(b) = payload else {
        return vec![payload.clone()];
    };
    crate::utils::split_byte_lines(b)
        .into_iter()
        .map(PipelinePayload::Bytes)
        .collect()
}

const LINES: Flag = Flag {
    id: "lines",
    short: Some('n'),
    long: Some("lines"),
    aliases: &[],
    value: FlagValue::Required(Value {
        name: "N",
        kind: ValueKind::Count,
    }),
    description: "How many lines or items to return (10 when not given)",
};

const FILES: Positional = Positional {
    name: "FILE",
    kind: ValueKind::Path,
    description: "Read these files instead of the pipeline",
    required: false,
};

const LINE_COUNT_SIGNATURE: Signature = Signature {
    flags: &[LINES],
    rest: Some(FILES),
    number_flag: Some("lines"),
    ..Signature::NONE
};

/// No file at all, or `-`: the shell's standard input when no pipeline feeds
/// the command.
fn files_read_stdin(args: &Arguments) -> bool {
    args.rest().is_empty() || args.rest().iter().any(|file| file.to_text() == "-")
}

pub static HEAD: CommandSpec = CommandSpec {
    name: "head",
    aliases: &[],
    summary: "Return the first N lines of a file or items of a pipeline",
    description: "Reads a file line by line, or a pipeline item by item, and stops \
        as soon as it has N of them, so the upstream stages are cancelled rather \
        than run to completion.",
    signature: LINE_COUNT_SIGNATURE,
    examples: &[
        Example {
            input: "ls | head -n 5",
            explanation: "The first five entries ls returns.",
        },
        Example {
            input: "head -3 log.txt",
            explanation: "The first three lines of log.txt.",
        },
    ],
    related: &["tail", "uniq"],
    contract: Contract {
        shadows: Some(Shadowing {
            reads_stdin: Some(files_read_stdin),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub static TAIL: CommandSpec = CommandSpec {
    name: "tail",
    aliases: &[],
    summary: "Return the last N lines of a file or items of a pipeline",
    description: "Keeps the last N lines of a file, or items of a pipeline, and \
        returns them once the input ends. Counting from the start (`tail +N`, \
        `tail -n +N`) and following a file (`-f`) are the `tail` utility's.",
    signature: LINE_COUNT_SIGNATURE,
    examples: &[
        Example {
            input: "tail -n 20 error.log",
            explanation: "The last twenty lines of error.log.",
        },
        Example {
            input: "ls | tail -n 3",
            explanation: "The last three entries ls returns.",
        },
    ],
    related: &["head", "uniq"],
    contract: Contract {
        shadows: Some(Shadowing {
            defers: Some(counts_from_start),
            reads_stdin: Some(files_read_stdin),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        ..Contract::NONE
    },
};

/// `tail +N` starts at line N, which the builtin, counting from the end, does
/// not do.
fn counts_from_start(args: &Arguments) -> bool {
    args.rest()
        .iter()
        .any(|file| matches!(file, Val::String(word) if word.starts_with('+')))
}

fn line_count(args: &Arguments) -> usize {
    args.int("lines")
        .map_or(10, |n| usize::try_from(n).unwrap_or(usize::MAX))
}

fn file_operands(args: &Arguments) -> Vec<String> {
    args.rest().iter().map(Val::to_text).collect()
}

fn resolve_canonical_paths(
    paths: &[String],
    env: &Env,
    cmd: &str,
) -> Result<Vec<PathBuf>, ShellError> {
    let mut canonical = Vec::new();
    for p in paths {
        let raw = resolve_user_path(p, env);
        let path = std::fs::canonicalize(&raw).map_err(|e| format!("Invalid path {raw:?}: {e}"))?;
        check_read_file(env, cmd, path.clone())?;
        canonical.push(path);
    }
    Ok(canonical)
}

pub fn head_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let n = line_count(&args);
    let paths = file_operands(&args);

    if paths.is_empty() {
        if let Some(mut rx) = in_rx {
            tokio::spawn(async move {
                let mut count = 0;
                'outer: while count < n {
                    if let Some(payload) = rx.recv().await {
                        let items = split_multiline_payload(&payload);
                        for item in items {
                            if count >= n {
                                break 'outer;
                            }
                            if tx.send(item).await.is_err() {
                                return;
                            }
                            count += 1;
                        }
                    } else {
                        break;
                    }
                }
            });
        }
        return Ok(());
    }

    let canonical_paths = resolve_canonical_paths(&paths, env, "head")?;

    tokio::spawn(async move {
        for path in canonical_paths {
            let file = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx
                        .send(PipelinePayload::Structured(
                            ShellError::new(
                                ErrorCode::IoError,
                                format!("Failed to open file {path:?}: {e}"),
                            )
                            .maybe_with_span(span)
                            .into(),
                        ))
                        .await;
                    return;
                }
            };
            let reader = std::io::BufReader::new(file);
            for line in reader.lines().take(n) {
                match line {
                    Ok(l) => {
                        let payload = PipelinePayload::Data(Arc::new(Val::String(l)));
                        if tx.send(payload).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        let _ = tx
                            .send(PipelinePayload::Structured(
                                ShellError::new(
                                    ErrorCode::IoError,
                                    format!("Error reading {path:?}: {e}"),
                                )
                                .maybe_with_span(span)
                                .into(),
                            ))
                            .await;
                        return;
                    }
                }
            }
        }
    });

    Ok(())
}

pub fn tail_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let n = line_count(&args);
    let paths = file_operands(&args);

    if paths.is_empty() {
        if let Some(mut rx) = in_rx {
            tokio::spawn(async move {
                let mut buffer: std::collections::VecDeque<PipelinePayload> =
                    std::collections::VecDeque::new();
                while let Some(payload) = rx.recv().await {
                    let items = split_multiline_payload(&payload);
                    for item in items {
                        if buffer.len() >= n {
                            buffer.pop_front();
                        }
                        buffer.push_back(item);
                    }
                }
                for payload in buffer {
                    if tx.send(payload).await.is_err() {
                        break;
                    }
                }
            });
        }
        return Ok(());
    }

    let canonical_paths = resolve_canonical_paths(&paths, env, "tail")?;

    tokio::spawn(async move {
        for path in canonical_paths {
            let file = match std::fs::File::open(&path) {
                Ok(f) => f,
                Err(e) => {
                    let _ = tx
                        .send(PipelinePayload::Structured(
                            ShellError::new(
                                ErrorCode::IoError,
                                format!("Failed to open file {path:?}: {e}"),
                            )
                            .maybe_with_span(span)
                            .into(),
                        ))
                        .await;
                    return;
                }
            };
            let reader = std::io::BufReader::new(file);
            let mut buffer: std::collections::VecDeque<String> =
                std::collections::VecDeque::with_capacity(n + 1);
            for line in reader.lines() {
                match line {
                    Ok(l) => {
                        if buffer.len() >= n {
                            buffer.pop_front();
                        }
                        buffer.push_back(l);
                    }
                    Err(e) => {
                        let _ = tx
                            .send(PipelinePayload::Structured(
                                ShellError::new(
                                    ErrorCode::IoError,
                                    format!("Error reading {path:?}: {e}"),
                                )
                                .maybe_with_span(span)
                                .into(),
                            ))
                            .await;
                        return;
                    }
                }
            }
            for line in buffer {
                let payload = PipelinePayload::Data(Arc::new(Val::String(line)));
                if tx.send(payload).await.is_err() {
                    return;
                }
            }
        }
    });

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DuplicateFilter {
    All,
    RepeatedOnly,
    AllRepeated,
    UniqueOnly,
}

#[derive(Debug, Clone)]
pub(crate) struct UniqArgs {
    filter: DuplicateFilter,
    count: bool,
    ignore_case: bool,
    skip_fields: usize,
    skip_chars: usize,
    zero_terminated: bool,
    input_file: Option<String>,
    output_file: Option<String>,
}

impl UniqArgs {
    fn from_arguments(args: &Arguments) -> Self {
        let count = |id| {
            args.int(id)
                .map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX))
        };
        let file = |name| {
            args.operand(name)
                .map(Val::to_text)
                .filter(|file| file != "-")
        };
        UniqArgs {
            filter: match args.text("filter") {
                Some("repeated") => DuplicateFilter::RepeatedOnly,
                Some("all-repeated") => DuplicateFilter::AllRepeated,
                Some("unique") => DuplicateFilter::UniqueOnly,
                _ => DuplicateFilter::All,
            },
            count: args.flag("count"),
            ignore_case: args.flag("ignore-case"),
            skip_fields: count("skip-fields"),
            skip_chars: count("skip-chars"),
            zero_terminated: args.flag("zero-terminated"),
            input_file: file("INPUT"),
            output_file: file("OUTPUT"),
        }
    }
}

const fn filter(short: char, long: &'static str, description: &'static str) -> Flag {
    Flag {
        id: "filter",
        short: Some(short),
        long: Some(long),
        aliases: &[],
        value: FlagValue::Set(long),
        description,
    }
}

const fn skip(short: char, long: &'static str, description: &'static str) -> Flag {
    Flag {
        id: long,
        short: Some(short),
        long: Some(long),
        aliases: &[],
        value: FlagValue::Required(Value {
            name: "N",
            kind: ValueKind::Count,
        }),
        description,
    }
}

/// No input file, or `-`.
fn uniq_reads_stdin(args: &Arguments) -> bool {
    args.operand("INPUT")
        .is_none_or(|file| file.to_text() == "-")
}

pub static UNIQ: CommandSpec = CommandSpec {
    name: "uniq",
    aliases: &[],
    summary: "Collapse adjacent duplicate lines or items",
    description: "Compares each line of a file, or item of a pipeline, with the \
        one before it and keeps one of each run of equal neighbours. Sort first \
        to collapse duplicates that are not adjacent.",
    signature: Signature {
        flags: &[
            Flag::switch(
                "count",
                Some('c'),
                Some("count"),
                "Prefix each line with how many times it occurred",
            ),
            filter('d', "repeated", "Only lines that repeat, once per run"),
            filter('D', "all-repeated", "Every line of each repeated run"),
            filter('u', "unique", "Only lines that do not repeat"),
            Flag::switch(
                "ignore-case",
                Some('i'),
                Some("ignore-case"),
                "Compare without regard to case",
            ),
            skip('f', "skip-fields", "Compare from field N + 1 on"),
            skip('s', "skip-chars", "Compare from character N + 1 on"),
            Flag::switch(
                "zero-terminated",
                Some('z'),
                Some("zero-terminated"),
                "Lines end with a NUL byte instead of a newline",
            ),
        ],
        positionals: &[
            Positional {
                name: "INPUT",
                kind: ValueKind::Path,
                description: "Read this file instead of the pipeline; `-` is standard input",
                required: false,
            },
            Positional {
                name: "OUTPUT",
                kind: ValueKind::Path,
                description: "Write to this file; `-` is standard output",
                required: false,
            },
        ],
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "echo a a b b c | uniq",
            explanation: "One of each run: a, b, c.",
        },
        Example {
            input: "echo a a b c c | uniq -d",
            explanation: "Only the lines that repeat: a, c.",
        },
        Example {
            input: "echo a a b | uniq -c",
            explanation: "Each line with its count.",
        },
    ],
    related: &["sort", "head", "tail"],
    contract: Contract {
        shadows: Some(Shadowing {
            reads_stdin: Some(uniq_reads_stdin),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        ..Contract::NONE
    },
};

fn extract_comparison_key<'a>(
    s: &'a str,
    skip_fields: usize,
    skip_chars: usize,
    ignore_case: bool,
) -> std::borrow::Cow<'a, str> {
    let mut remainder = s;
    if skip_fields > 0 {
        let mut fields_skipped = 0;
        let mut chars = remainder.char_indices().peekable();
        let mut end_offset = remainder.len();
        while fields_skipped < skip_fields {
            while let Some(&(_, ch)) = chars.peek() {
                if ch.is_whitespace() {
                    chars.next();
                } else {
                    break;
                }
            }
            if chars.peek().is_none() {
                end_offset = remainder.len();
                break;
            }
            while let Some(&(_, ch)) = chars.peek() {
                if !ch.is_whitespace() {
                    chars.next();
                } else {
                    break;
                }
            }
            fields_skipped += 1;
            if fields_skipped == skip_fields {
                end_offset = chars.peek().map(|&(idx, _)| idx).unwrap_or(remainder.len());
                break;
            }
        }
        remainder = &remainder[end_offset..];
    }

    if skip_chars > 0 {
        let skip_idx = remainder
            .char_indices()
            .nth(skip_chars)
            .map(|(idx, _)| idx)
            .unwrap_or(remainder.len());
        remainder = &remainder[skip_idx..];
    }

    if ignore_case {
        std::borrow::Cow::Owned(remainder.to_lowercase())
    } else {
        std::borrow::Cow::Borrowed(remainder)
    }
}

enum UniqOutput {
    Channel(PipeSender),
    File(tokio::io::BufWriter<tokio::fs::File>),
}

impl UniqOutput {
    async fn emit_payload(
        &mut self,
        payload: PipelinePayload,
        zero_terminated: bool,
    ) -> Result<(), ()> {
        match self {
            Self::Channel(tx) => tx.send(payload).await.map_err(|_| ()),
            Self::File(writer) => {
                use tokio::io::AsyncWriteExt;
                let text = match &payload {
                    PipelinePayload::Data(val) => val_to_display_string(val),
                    PipelinePayload::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                    PipelinePayload::Structured(_) => return Ok(()),
                };
                let sep = if zero_terminated { b"\0" } else { b"\n" };
                writer.write_all(text.as_bytes()).await.map_err(|_| ())?;
                writer.write_all(sep).await.map_err(|_| ())?;
                Ok(())
            }
        }
    }

    async fn flush(&mut self) -> Result<(), ()> {
        if let Self::File(writer) = self {
            use tokio::io::AsyncWriteExt;
            writer.flush().await.map_err(|_| ())?;
        }
        Ok(())
    }
}

fn format_count_payload(count: usize, payload: &PipelinePayload) -> PipelinePayload {
    match payload {
        PipelinePayload::Data(val) => {
            let s = val_to_display_string(val);
            PipelinePayload::Data(Arc::new(Val::String(format!("{:7} {}", count, s))))
        }
        PipelinePayload::Bytes(b) => {
            let s = String::from_utf8_lossy(b);
            PipelinePayload::Data(Arc::new(Val::String(format!("{:7} {}", count, s))))
        }
        other => other.clone(),
    }
}

struct UniqEngine {
    config: UniqArgs,
    output: UniqOutput,
    current_key: Option<String>,
    current_item: Option<PipelinePayload>,
    count: usize,
    emitted_count: usize,
}

impl UniqEngine {
    fn new(config: UniqArgs, output: UniqOutput) -> Self {
        Self {
            config,
            output,
            current_key: None,
            current_item: None,
            count: 0,
            emitted_count: 0,
        }
    }

    fn key_for_payload(&self, payload: &PipelinePayload) -> String {
        match payload {
            PipelinePayload::Data(val) => match val.as_ref() {
                Val::String(s) => extract_comparison_key(
                    s,
                    self.config.skip_fields,
                    self.config.skip_chars,
                    self.config.ignore_case,
                )
                .into_owned(),
                other => {
                    if self.config.skip_fields == 0
                        && self.config.skip_chars == 0
                        && !self.config.ignore_case
                    {
                        format!("{other:?}")
                    } else {
                        let s = val_to_display_string(other);
                        extract_comparison_key(
                            &s,
                            self.config.skip_fields,
                            self.config.skip_chars,
                            self.config.ignore_case,
                        )
                        .into_owned()
                    }
                }
            },
            PipelinePayload::Bytes(b) => {
                let s = String::from_utf8_lossy(b);
                extract_comparison_key(
                    &s,
                    self.config.skip_fields,
                    self.config.skip_chars,
                    self.config.ignore_case,
                )
                .into_owned()
            }
            PipelinePayload::Structured(_) => String::new(),
        }
    }

    async fn feed(&mut self, item: PipelinePayload) -> Result<(), ()> {
        let key = self.key_for_payload(&item);
        let is_same = self.current_key.as_ref() == Some(&key);

        if is_same {
            self.count += 1;
            match self.config.filter {
                DuplicateFilter::AllRepeated => {
                    if self.count == 2 {
                        if let Some(first) = self.current_item.take() {
                            self.output
                                .emit_payload(first, self.config.zero_terminated)
                                .await?;
                        }
                        self.output
                            .emit_payload(item, self.config.zero_terminated)
                            .await?;
                    } else if self.count > 2 {
                        self.output
                            .emit_payload(item, self.config.zero_terminated)
                            .await?;
                    }
                }
                DuplicateFilter::RepeatedOnly if !self.config.count && self.emitted_count == 0 => {
                    self.output
                        .emit_payload(item, self.config.zero_terminated)
                        .await?;
                    self.emitted_count = 1;
                }
                _ => {}
            }
        } else {
            self.flush_current().await?;
            self.current_key = Some(key);
            self.count = 1;
            self.emitted_count = 0;

            if self.config.filter == DuplicateFilter::All && !self.config.count {
                self.output
                    .emit_payload(item.clone(), self.config.zero_terminated)
                    .await?;
                self.emitted_count = 1;
                self.current_item = None;
            } else {
                self.current_item = Some(item);
            }
        }
        Ok(())
    }

    async fn flush_current(&mut self) -> Result<(), ()> {
        if self.count == 0 {
            return Ok(());
        }

        let count = self.count;
        let item = self.current_item.take();

        match self.config.filter {
            DuplicateFilter::All => {
                if self.config.count
                    && let Some(it) = item
                {
                    let formatted = format_count_payload(count, &it);
                    self.output
                        .emit_payload(formatted, self.config.zero_terminated)
                        .await?;
                }
            }
            DuplicateFilter::UniqueOnly => {
                if count == 1
                    && let Some(it) = item
                {
                    let payload = if self.config.count {
                        format_count_payload(count, &it)
                    } else {
                        it
                    };
                    self.output
                        .emit_payload(payload, self.config.zero_terminated)
                        .await?;
                }
            }
            DuplicateFilter::RepeatedOnly => {
                if count >= 2
                    && self.config.count
                    && let Some(it) = item
                {
                    let formatted = format_count_payload(count, &it);
                    self.output
                        .emit_payload(formatted, self.config.zero_terminated)
                        .await?;
                }
            }
            DuplicateFilter::AllRepeated => {}
        }

        self.count = 0;
        self.emitted_count = 0;
        self.current_key = None;
        Ok(())
    }

    async fn finish(&mut self) -> Result<(), ()> {
        self.flush_current().await?;
        self.output.flush().await
    }
}

pub fn uniq_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let config = UniqArgs::from_arguments(&args);

    let canonical_input = if let Some(ref p) = config.input_file {
        let raw = resolve_user_path(p, env);
        let path = std::fs::canonicalize(&raw).map_err(|e| format!("Invalid path {raw:?}: {e}"))?;
        check_read_file(env, "uniq", path.clone())?;
        Some(path)
    } else {
        None
    };

    let canonical_output = if let Some(ref p) = config.output_file {
        let raw = resolve_user_path(p, env);
        let path = if raw.exists() {
            std::fs::canonicalize(&raw).map_err(|e| format!("Invalid path {raw:?}: {e}"))?
        } else if let Some(parent) = raw.parent() {
            let canon_parent =
                std::fs::canonicalize(parent).map_err(|e| format!("Invalid path {raw:?}: {e}"))?;
            canon_parent.join(raw.file_name().unwrap_or_default())
        } else {
            raw
        };
        env.enforce_capability("uniq", CapAction::WriteFile(path.clone()))?;
        Some(path)
    } else {
        None
    };

    tokio::spawn(async move {
        use tokio::io::AsyncBufReadExt;

        let output = if let Some(out_path) = canonical_output {
            match tokio::fs::File::create(&out_path).await {
                Ok(f) => UniqOutput::File(tokio::io::BufWriter::new(f)),
                Err(e) => {
                    let _ = tx
                        .send(PipelinePayload::Structured(
                            ShellError::new(
                                ErrorCode::IoError,
                                format!("Failed to create output file {:?}: {}", out_path, e),
                            )
                            .maybe_with_span(span)
                            .into(),
                        ))
                        .await;
                    return;
                }
            }
        } else {
            UniqOutput::Channel(tx.clone())
        };

        let mut engine = UniqEngine::new(config, output);

        if let Some(in_path) = canonical_input {
            match tokio::fs::File::open(&in_path).await {
                Ok(file) => {
                    let reader = tokio::io::BufReader::new(file);
                    let mut lines = reader.lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let payload = PipelinePayload::Data(Arc::new(Val::String(line)));
                        if engine.feed(payload).await.is_err() {
                            return;
                        }
                    }
                }
                Err(e) => {
                    let _ = tx
                        .send(PipelinePayload::Structured(
                            ShellError::new(
                                ErrorCode::IoError,
                                format!("Failed to read file {:?}: {}", in_path, e),
                            )
                            .maybe_with_span(span)
                            .into(),
                        ))
                        .await;
                    return;
                }
            }
        } else if let Some(mut rx) = in_rx {
            while let Some(payload) = rx.recv().await {
                if let PipelinePayload::Structured(s) = payload {
                    if tx.send(PipelinePayload::Structured(s)).await.is_err() {
                        return;
                    }
                    continue;
                }
                for item in split_multiline_payload(&payload) {
                    if engine.feed(item).await.is_err() {
                        return;
                    }
                }
            }
        } else {
            let stdin = tokio::io::stdin();
            let reader = tokio::io::BufReader::new(stdin);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let payload = PipelinePayload::Data(Arc::new(Val::String(line)));
                if engine.feed(payload).await.is_err() {
                    return;
                }
            }
        }

        let _ = engine.finish().await;
    });

    Ok(())
}

pub fn echo_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    _env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let mut no_newline = false;
    let mut interpret_escapes = false;
    let mut idx = 0;

    while idx < args.len() {
        let s = val_to_display_string(&args[idx]);
        if s.starts_with('-')
            && s.len() > 1
            && s.chars().skip(1).all(|c| c == 'n' || c == 'e' || c == 'E')
        {
            for c in s.chars().skip(1) {
                match c {
                    'n' => no_newline = true,
                    'e' => interpret_escapes = true,
                    'E' => interpret_escapes = false,
                    _ => {}
                }
            }
            idx += 1;
        } else {
            break;
        }
    }

    let mut parts = Vec::new();
    for arg in &args[idx..] {
        parts.push(val_to_display_string(arg));
    }
    let echo_str = parts.join(" ");

    let (result_str, stop_output) = if interpret_escapes {
        interpret_ansi_escapes(&echo_str)
    } else {
        (echo_str, false)
    };

    // A line is a value; text without its newline (`-n`, `\c`) is exactly
    // these bytes, which every writer passes through unchanged.
    let payload = if no_newline || stop_output {
        PipelinePayload::Bytes(result_str.into_bytes().into())
    } else {
        PipelinePayload::Data(Arc::new(Val::String(result_str)))
    };
    tokio::spawn(async move {
        let _ = tx.send(payload).await;
    });

    Ok(())
}

pub static CLEAR: CommandSpec = CommandSpec {
    name: "clear",
    aliases: &[],
    summary: "Clear the terminal",
    description: "Clears the screen and the scrollback, and moves the cursor home.",
    signature: Signature::NONE,
    examples: &[],
    related: &["wrap"],
    contract: Contract::NONE,
};

pub fn clear_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    _env: &Env,
    _tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    print!("\x1B[2J\x1B[3J\x1B[1;1H");
    let _ = std::io::stdout().flush();
    Ok(())
}

pub static WRAP: CommandSpec = CommandSpec {
    name: "wrap",
    aliases: &[],
    summary: "Scroll the screen clear, keeping the scrollback",
    description: "Prints a screenful of blank lines and moves the cursor home, so \
        the screen is empty but what was on it stays in the scrollback.",
    signature: Signature::NONE,
    examples: &[],
    related: &["clear"],
    contract: Contract::NONE,
};

pub fn wrap_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    _env: &Env,
    _tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let (_, h) = fshell_terminal::size().unwrap_or((80, 24));
    print!("{}", "\n".repeat(h as usize));
    print!("\x1B[1;1H");
    let _ = std::io::stdout().flush();
    Ok(())
}

pub static TYPE: CommandSpec = CommandSpec {
    name: "type",
    aliases: &[],
    summary: "Tell what a command name runs",
    description: "Emits a record per NAME with its `type`, resolved in the order \
        dispatch resolves a command: `user-function`, `builtin`, `alias` (with its \
        `expansion`), `keyword`, `external` (with its `path`) or `not-found`.",
    signature: Signature {
        rest: Some(Positional {
            name: "NAME",
            kind: ValueKind::Text,
            description: "",
            required: true,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "type ls git ll",
        explanation: "Whether each is a builtin, an alias or a program.",
    }],
    related: &["which", "alias"],
    contract: Contract {
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn type_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    for name in args.rest().iter().map(Val::to_text) {
        let result = type_one(&name, env);
        let tx_clone = tx.clone();
        tokio::spawn(async move {
            let _ = tx_clone.send(PipelinePayload::Data(Arc::new(result))).await;
        });
    }

    Ok(())
}

fn type_one(name: &str, env: &Env) -> Val {
    let record = |kind: &str| {
        let mut m = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
        m.insert(ustr::ustr("name"), Val::String(name.to_string()));
        m.insert(ustr::ustr("type"), Val::String(kind.to_string()));
        m
    };

    // The order dispatch resolves a command word in.
    if env.fns.read().contains_key(name) || env.posix_fns.read().contains_key(name) {
        return Val::Map(record("user-function"));
    }
    if env.get_builtin(name).is_some() || env.get_async_builtin(name).is_some() {
        return Val::Map(record("builtin"));
    }
    if let Some(expansion) = env.get_alias(name) {
        let mut m = record("alias");
        m.insert(ustr::ustr("expansion"), Val::String(expansion));
        return Val::Map(m);
    }
    if is_pipeline_keyword(name) {
        return Val::Map(record("keyword"));
    }

    let env_path = Some(env.vars.read()).and_then(|vars| {
        vars.get("env").and_then(|v| {
            if let fshell_core::Val::Map(map) = v {
                map.get(&ustr::ustr("PATH")).and_then(|pv| {
                    if let fshell_core::Val::String(s) = pv {
                        Some(s.clone())
                    } else {
                        None
                    }
                })
            } else {
                None
            }
        })
    });
    let normalized_path =
        fshell_engine::normalize_path_for_cwd(env_path.as_deref().unwrap_or_default(), &env.cwd());
    if fshell_engine::is_external_command_at(name, Some(&normalized_path), &env.cwd()) {
        let path =
            fshell_engine::resolve_cached_command_path_at(name, Some(&normalized_path), &env.cwd())
                .map(std::path::PathBuf::from);
        let mut m = record("external");
        if let Some(p) = path {
            m.insert(
                ustr::ustr("path"),
                Val::String(p.to_string_lossy().to_string()),
            );
        }
        return Val::Map(m);
    }

    Val::Map(record("not-found"))
}

/// Whether the parser reads `name` after a pipe as one of the language's own
/// stages rather than as a command.
fn is_pipeline_keyword(name: &str) -> bool {
    use fshell_core::{Expr, PipelineStage, Stmt};
    [format!("x | {name} f"), format!("x | {name}")]
        .iter()
        .any(|source| {
            let Ok(stmts) = fshell_core::Parser::new(source).parse_statements() else {
                return false;
            };
            let [stmt] = stmts.as_slice() else {
                return false;
            };
            let Stmt::Expr(expr) = stmt.unpack() else {
                return false;
            };
            let Expr::Pipeline(pipeline) = expr.unpack() else {
                return false;
            };
            pipeline.stages.get(1).is_some_and(|stage| {
                !matches!(
                    stage,
                    PipelineStage::CommandCall { .. } | PipelineStage::BoundaryOperator { .. }
                )
            })
        })
}

pub static PWD: CommandSpec = CommandSpec {
    name: "pwd",
    aliases: &[],
    summary: "Print the working directory",
    description: "Emits the absolute path of the working directory.",
    signature: Signature::NONE,
    examples: &[Example {
        input: "pwd",
        explanation: "Where the shell is.",
    }],
    related: &["cd"],
    contract: Contract {
        query: true,
        ..Contract::NONE
    },
};

pub fn pwd_builtin(
    _in_rx: Option<PipeStream>,
    _args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let current_dir = env.cwd();
    env.enforce_capability("pwd", CapAction::ReadDir(current_dir.clone()))?;

    let path_str = current_dir.to_string_lossy().to_string();
    tokio::spawn(async move {
        let _ = tx
            .send(PipelinePayload::Data(Arc::new(Val::String(path_str))))
            .await;
    });

    Ok(())
}

pub fn watch_builtin(
    _in_rx: Option<PipeStream>,
    args: Vec<Val>,
    env: &Env,
    tx: PipeSender,
    span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let mut path_args = Vec::new();
    for arg in &args {
        if let Val::String(s) = arg {
            path_args.push(s.clone());
        } else {
            return Err(ShellError::new(
                ErrorCode::InvalidArgument,
                "watch argument must be a string path",
            )
            .maybe_with_span(span));
        }
    }

    let raw_path = if !path_args.is_empty() {
        resolve_user_path(&path_args[0], env)
    } else {
        env.cwd()
    };

    let target_path = std::fs::canonicalize(&raw_path)
        .map_err(|e| format!("Invalid path {:?}: {}", raw_path, e))?;

    env.enforce_capability("watch", CapAction::ReadDir(target_path.clone()))?;

    env.track_read(target_path.clone());

    if target_path.is_dir() {
        let entries = std::fs::read_dir(&target_path)
            .map_err(|e| format!("Failed to read directory {:?}: {}", target_path, e))?;

        tokio::spawn(async move {
            for entry in entries.flatten() {
                let metadata = entry.metadata().ok();
                let file_name = entry.file_name().to_string_lossy().to_string();

                if file_name.starts_with('.') {
                    continue;
                }

                let is_dir = metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                let size = metadata.as_ref().map(|m| m.len() as i64).unwrap_or(0);

                let mut map =
                    indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
                map.insert(ustr::ustr("name"), Val::String(file_name));
                map.insert(
                    ustr::ustr("type"),
                    Val::String(if is_dir {
                        "dir".to_string()
                    } else {
                        "file".to_string()
                    }),
                );
                map.insert(ustr::ustr("size"), Val::Int(size));

                if let Some(m) = metadata
                    && let Ok(modified) = m.modified()
                {
                    let datetime: chrono::DateTime<chrono::Utc> = modified.into();
                    map.insert(ustr::ustr("last_modified"), Val::DateTime(datetime));
                }

                let payload = PipelinePayload::Data(Arc::new(Val::Map(map)));
                if tx.send(payload).await.is_err() {
                    break;
                }
            }
        });
    } else {
        let metadata = std::fs::metadata(&target_path)
            .map_err(|e| format!("Failed to access file {:?}: {}", target_path, e))?;
        tokio::spawn(async move {
            let file_name = target_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let size = metadata.len() as i64;
            let mut map = indexmap::IndexMap::with_hasher(fshell_hash::FxBuildHasher::default());
            map.insert(ustr::ustr("name"), Val::String(file_name));
            map.insert(ustr::ustr("type"), Val::String("file".to_string()));
            map.insert(ustr::ustr("size"), Val::Int(size));
            if let Ok(modified) = metadata.modified() {
                let datetime: chrono::DateTime<chrono::Utc> = modified.into();
                map.insert(ustr::ustr("last_modified"), Val::DateTime(datetime));
            }
            let payload = PipelinePayload::Data(Arc::new(Val::Map(map)));
            let _ = tx.send(payload).await;
        });
    }

    Ok(())
}

pub static MKDIR: CommandSpec = CommandSpec {
    name: "mkdir",
    aliases: &[],
    summary: "Create directories",
    description: "Creates each directory named, under the write capabilities in \
        force. Without `-p` the parent must exist and the directory must not.",
    signature: Signature {
        flags: &[Flag::switch(
            "parents",
            Some('p'),
            Some("parents"),
            "Create missing parents too, and accept a directory that exists",
        )],
        rest: Some(Positional {
            name: "DIRECTORY",
            kind: ValueKind::Path,
            description: "",
            required: true,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "mkdir -p build/out",
        explanation: "Create build/out and build if it is missing.",
    }],
    related: &["touch"],
    contract: Contract {
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn mkdir_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let make_parents = args.flag("parents");
    for directory in args.rest() {
        let path = resolve_user_path(&directory.to_text(), env);
        env.enforce_capability("mkdir", CapAction::WriteDir(path.clone()))?;

        if make_parents {
            std::fs::create_dir_all(&path).map_err(|e| {
                format!("mkdir: cannot create directory '{}': {}", path.display(), e)
            })?;
        } else {
            std::fs::create_dir(&path).map_err(|e| {
                format!("mkdir: cannot create directory '{}': {}", path.display(), e)
            })?;
        }
    }

    drop(tx);
    Ok(())
}

#[cfg(unix)]
fn touch_existing_file(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path_cstr = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let ret = unsafe { libc::utimensat(libc::AT_FDCWD, path_cstr.as_ptr(), std::ptr::null(), 0) };
    if ret == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn touch_existing_file(_path: &std::path::Path) -> std::io::Result<()> {
    Ok(())
}

pub static TOUCH: CommandSpec = CommandSpec {
    name: "touch",
    aliases: &[],
    summary: "Create files or update their timestamps",
    description: "Creates each file that does not exist, empty, and sets the access \
        and modification times of each one that does to now, under the write \
        capabilities in force.",
    signature: Signature {
        rest: Some(Positional {
            name: "FILE",
            kind: ValueKind::Path,
            description: "",
            required: true,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "touch notes.md",
        explanation: "Create notes.md, or mark it as modified now.",
    }],
    related: &["mkdir"],
    contract: Contract {
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn touch_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    for file in file_operands(&args) {
        let path = resolve_user_path(&file, env);
        env.enforce_capability("touch", CapAction::WriteFile(path.clone()))?;

        if path.exists() {
            touch_existing_file(&path)
                .map_err(|e| format!("touch: cannot set times for '{}': {}", path.display(), e))?;
        } else {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&path)
                .map_err(|e| format!("touch: cannot create file '{}': {}", path.display(), e))?;
        }
    }

    drop(tx);
    Ok(())
}

pub static CAT: CommandSpec = CommandSpec {
    name: "cat",
    aliases: &[],
    summary: "Print files, or pass a pipeline through",
    description: "Prints each file in turn, with `-` standing for the input. A stage \
        that takes records receives one record per line; the terminal and byte \
        readers get the bytes as stored. A file that cannot be read is reported \
        and the rest are still printed.",
    signature: Signature {
        rest: Some(Positional {
            name: "FILE",
            kind: ValueKind::Path,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "cat a.txt b.txt",
        explanation: "Print a.txt, then b.txt.",
    }],
    related: &["head", "tail"],
    contract: Contract {
        shadows: Some(Shadowing {
            reads_stdin: Some(files_read_stdin),
            ..Shadowing::NONE
        }),
        word_arguments: true,
        ..Contract::NONE
    },
};

pub fn cat_builtin(
    in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<SourceSpan>,
) -> Result<(), ShellError> {
    let paths = file_operands(&args);
    if paths.is_empty() {
        if let Some(mut stream) = in_rx {
            tokio::spawn(async move {
                while let Some(payload) = stream.recv().await {
                    if tx.send(payload).await.is_err() {
                        break;
                    }
                }
            });
        }
        return Ok(());
    }

    // A records consumer — a structured stage, or a collection of the
    // pipeline's values — receives one record per line; the terminal and byte
    // readers get the text exactly as stored.
    let as_records = env.downstream_input() == fshell_engine::InputPreference::Records
        && (!env.is_last_stage || env.is_captured);
    let tx_clone = tx.clone();
    let env_clone = env.clone();

    tokio::spawn(async move {
        let mut in_rx = in_rx;
        for path_str in paths {
            if path_str == "-" {
                if let Some(mut stream) = in_rx.take() {
                    while let Some(payload) = stream.recv().await {
                        if tx_clone.send(payload).await.is_err() {
                            return;
                        }
                    }
                }
                continue;
            }

            // Like the utility, a file that cannot be read is reported and the
            // rest are still printed; the command then fails with status 1.
            let fail = |message: String| {
                env_clone.record_command_failure(ShellError::new(ErrorCode::FileNotFound, message))
            };
            let path = resolve_user_path(&path_str, &env_clone);
            if let Err(e) = check_read_file(&env_clone, "cat", path.clone()) {
                let diag = fail(format!("cat: {e}"));
                let _ = tx_clone.send(PipelinePayload::Structured(diag)).await;
                continue;
            }
            let file = match tokio::fs::File::open(&path).await {
                Ok(file) => file,
                Err(e) => {
                    let diag = fail(format!("cat: {path_str}: {}", io_reason(&e)));
                    let _ = tx_clone.send(PipelinePayload::Structured(diag)).await;
                    continue;
                }
            };
            if let Err(e) = send_file(file, as_records, &tx_clone, &env_clone).await {
                let diag = fail(format!("cat: {path_str}: {}", io_reason(&e)));
                let _ = tx_clone.send(PipelinePayload::Structured(diag)).await;
            }
        }
    });

    Ok(())
}

/// An I/O error's description without Rust's "(os error N)" suffix.
fn io_reason(error: &std::io::Error) -> String {
    let text = error.to_string();
    match text.rfind(" (os error ") {
        Some(index) => text[..index].to_string(),
        None => text,
    }
}

/// Stream a file: raw chunks, or one record per line for a records consumer.
async fn send_file(
    file: tokio::fs::File,
    as_records: bool,
    tx: &PipeSender,
    env: &Env,
) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};
    let cancelled = || env.job_control.cancellation.load(Ordering::Acquire);
    if !as_records {
        let mut file = file;
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 || cancelled() {
                return Ok(());
            }
            if tx
                .send(PipelinePayload::Bytes(buf[..n].to_vec().into()))
                .await
                .is_err()
            {
                return Ok(());
            }
        }
    }
    let mut reader = tokio::io::BufReader::new(file);
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line).await? == 0 || cancelled() {
            return Ok(());
        }
        let value = match std::str::from_utf8(&line) {
            Ok(text) => Val::String(
                text.strip_suffix("\r\n")
                    .or_else(|| text.strip_suffix('\n'))
                    .unwrap_or(text)
                    .to_string(),
            ),
            Err(_) => Val::Blob(line.clone()),
        };
        if tx
            .send(PipelinePayload::Data(Arc::new(value)))
            .await
            .is_err()
        {
            return Ok(());
        }
    }
}
