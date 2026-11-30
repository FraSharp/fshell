// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

#![allow(clippy::unnecessary_cast)]
use crate::utils::{
    change_dir_and_update_caps, check_read_file, expand_tilde_for_env, interpret_ansi_escapes,
    resolve_user_path, saturating_i64, val_to_display_string,
};
use fshell_core::Diagnostic;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_engine::command::{
    Arguments, Choice, CommandSpec, Contract, Example, Flag, FlagValue, Invocation, OptionSyntax,
    Positional, Presentation, Shadowing, Signature, Value, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use std::collections::{HashMap, HashSet};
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

const WHEN: &[Choice] = &[
    Choice {
        value: "always",
        aliases: &["yes", "force"],
        description: "Always",
    },
    Choice {
        value: "auto",
        aliases: &["tty", "if-tty"],
        description: "When the output is a terminal",
    },
    Choice {
        value: "never",
        aliases: &["no", "none"],
        description: "Never",
    },
];

const fn when(
    id: &'static str,
    long: &'static str,
    aliases: &'static [&'static str],
    description: &'static str,
) -> Flag {
    Flag {
        id,
        short: None,
        long: Some(long),
        aliases,
        value: FlagValue::Optional {
            value: Value {
                name: "WHEN",
                kind: ValueKind::Choice(WHEN),
            },
            bare: "always",
        },
        description,
    }
}

const fn sort_by(short: char, value: &'static str, description: &'static str) -> Flag {
    Flag {
        id: "sort",
        short: Some(short),
        long: None,
        aliases: &[],
        value: FlagValue::Set(value),
        description,
    }
}

pub static LS: CommandSpec = CommandSpec {
    name: "ls",
    aliases: &[],
    summary: "List directory contents",
    description: "Lists each DIRECTORY, the current one by default. At a terminal \
        every listing is drawn from these records: a grid, one entry per line with \
        `-1`, `--format=single-column` or `-i`, the long form with `-l` or `-v`, an \
        indented tree with `--tree`, and one `name:` group per operand when several \
        are given. Records carry \
        `name`, `type`, `size`, `last_modified`, `git_status`, `is_executable` and \
        `is_symlink`, `directory` under several operands or `-R`, `depth` with \
        `--tree`, `inode` with `-i`, and with `-l` or `-v` also `permissions`, \
        `links`, `owner`, `group` and a symbolic link's `target`. Options it does \
        not implement belong to the `ls` on PATH.",
    signature: Signature {
        flags: &[
            Flag::switch(
                "all",
                Some('a'),
                Some("all"),
                "Include entries whose names begin with .",
            ),
            Flag::switch(
                "list-dirs",
                Some('d'),
                Some("list-dirs"),
                "List directories themselves, not their contents",
            ),
            Flag::switch(
                "long",
                Some('l'),
                Some("long"),
                "One entry per line with its details",
            ),
            Flag::switch("one", Some('1'), None, "One entry per line"),
            Flag {
                id: "format",
                short: None,
                long: Some("format"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FORMAT",
                    kind: ValueKind::Choice(&[Choice {
                        value: "single-column",
                        aliases: &[],
                        description: "One entry per line, as -1",
                    }]),
                }),
                description: "The layout",
            },
            Flag::switch(
                "human",
                Some('h'),
                Some("human-readable"),
                "Sizes in K, M and G",
            ),
            Flag::switch("raw", None, Some("raw"), "Sizes as text, exactly as stored"),
            Flag::switch(
                "inode",
                Some('i'),
                Some("inode"),
                "Each entry's inode number",
            ),
            sort_by('S', "size", "Largest first"),
            sort_by('t', "time", "Newest first"),
            Flag {
                id: "sort",
                short: None,
                long: Some("sort"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "KEY",
                    kind: ValueKind::Choice(&[
                        Choice {
                            value: "size",
                            aliases: &[],
                            description: "Largest first",
                        },
                        Choice {
                            value: "time",
                            aliases: &[],
                            description: "Newest first",
                        },
                    ]),
                }),
                description: "Sort by KEY instead of name",
            },
            Flag::switch("reverse", Some('r'), Some("reverse"), "Reverse the order"),
            Flag::switch(
                "group-directories-first",
                None,
                Some("group-directories-first"),
                "Directories before files",
            ),
            when("color", "color", &["colour"], "Colour the names"),
            when("icons", "icons", &[], "Show an icon per entry"),
            Flag::switch("git", None, Some("git"), "Each entry's git status"),
            Flag::switch(
                "dereference",
                Some('L'),
                Some("dereference"),
                "Describe what symbolic links point to",
            ),
            Flag {
                id: "recursive",
                short: Some('R'),
                long: Some("recursive"),
                aliases: &["recurse"],
                value: FlagValue::Switch,
                description: "List subdirectories too",
            },
            Flag::switch("tree", None, Some("tree"), "Draw subdirectories as a tree"),
            Flag {
                id: "depth",
                short: None,
                long: Some("depth"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "N",
                    kind: ValueKind::Count,
                }),
                description: "Descend at most N levels",
            },
            Flag {
                id: "exclude",
                short: Some('I'),
                long: Some("exclude"),
                aliases: &["ignore", "hide"],
                value: FlagValue::Required(Value {
                    name: "PATTERN",
                    kind: ValueKind::Text,
                }),
                description: "Leave out entries whose names match the glob PATTERN",
            },
            Flag::switch(
                "verbose",
                Some('v'),
                Some("verbose"),
                "Include permissions and ownership in records",
            ),
        ],
        rest: Some(Positional {
            name: "DIRECTORY",
            kind: ValueKind::Path,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "ls -la",
            explanation: "Every entry, hidden ones too, with details.",
        },
        Example {
            input: "ls | filter size > 1000000 | sort size desc",
            explanation: "Entries over a megabyte, largest first.",
        },
        Example {
            input: "ls --tree --depth 2 -I target",
            explanation: "Two levels of the tree, without target directories.",
        },
    ],
    related: &["files", "du"],
    contract: Contract {
        query: true,
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        schema: Some(crate::schema::ls_schema),
        presentation: ls_presentation,
        ..Contract::NONE
    },
};

/// The listing layout these words ask for; a word only running something can
/// produce leaves the layout to its default.
fn ls_presentation(args: &[Val]) -> Presentation {
    let arguments = match LS.parse(args) {
        Ok(Invocation::Run(arguments)) => Some(arguments),
        _ => None,
    };
    let flag = |id: &str| {
        arguments
            .as_ref()
            .is_some_and(|arguments| arguments.flag(id))
    };
    let tree = flag("tree");
    Presentation::Listing {
        one_per_line: !tree
            && (flag("one") || flag("format") || flag("recursive") || flag("inode")),
        tree,
    }
}

/// Whether `id`, an option taking WHEN, holds on a terminal or not.
fn when_given(args: &Arguments, id: &str, is_tty: bool) -> bool {
    match args.text(id) {
        Some("always") => true,
        Some("never") => false,
        _ => is_tty,
    }
}

/// The colours file names are drawn in, by `ls` and by completion alike: the
/// theme's for directories, links and executables, under the user's
/// `LS_COLORS`.
pub fn file_palette(env: &Env) -> fshell_ls::colors::Palette {
    use fshell_ls::colors::{Kind, Palette};
    let theme = env.active_theme();
    let sgr = |color: &fshell_core::theme::ThemeColor| {
        let (r, g, b) = color.to_rgb();
        format!("38;2;{r};{g};{b}")
    };
    let palette = Palette::default()
        .with(Kind::Directory, &sgr(&theme.completions.header_directory))
        .with(Kind::Symlink, &sgr(&theme.completions.header_flag))
        .with(Kind::Executable, &sgr(&theme.completions.header_command));
    match env.exported_value("LS_COLORS") {
        Some(ls_colors) => palette.with_ls_colors(&ls_colors.to_text()),
        None => palette,
    }
}

fn ls_config(args: &Arguments, env: &Env) -> fshell_ls::Config {
    let is_tty = fshell_engine::is_stdout_a_tty();
    let long = args.flag("long");
    fshell_ls::Config {
        path: env.cwd(),
        show_all: args.flag("all"),
        dot_entries: env.writes_directly(),
        list_dirs: args.flag("list-dirs"),
        long_listing: long,
        one_per_line: !is_tty || args.flag("one") || args.flag("format"),
        escape_names: is_tty,
        human_readable: args.flag("human"),
        raw: args.flag("raw"),
        show_inode: args.flag("inode"),
        sort_mode: match args.text("sort") {
            Some("size") => fshell_ls::SortMode::Size,
            Some("time") => fshell_ls::SortMode::Time,
            _ => fshell_ls::SortMode::Name,
        },
        reverse_sort: args.flag("reverse"),
        colors: when_given(args, "color", is_tty).then(|| file_palette(env)),
        tree: args.flag("tree"),
        tree_depth: args.int("depth").and_then(|n| usize::try_from(n).ok()),
        tree_exclude: args.values("exclude").iter().map(Val::to_text).collect(),
        group_directories_first: args.flag("group-directories-first"),
        show_icons: args.flag("icons") && when_given(args, "icons", is_tty),
        git: args.flag("git"),
        dereference: args.flag("dereference"),
        recursive: args.flag("recursive"),
        verbose: long || args.flag("verbose"),
    }
}

/// What each record of a listing carries, and the ownership lookups it reuses.
struct RecordFields<'a> {
    verbose: bool,
    inode: bool,
    raw: bool,
    with_target: bool,
    with_ownership: bool,
    escape_name: bool,
    /// The operand spelling the entries are listed under, when the listing
    /// names one.
    directory: Option<&'a str>,
    user_cache: &'a mut fxhash::FxHashMap<u32, String>,
    group_cache: &'a mut fxhash::FxHashMap<u32, String>,
}

fn fileinfo_to_val_map(
    info: &fshell_ls::FileInfo,
    arena: &[u8],
    depth: Option<usize>,
    fields: &mut RecordFields<'_>,
) -> fshell_core::FxIndexMap<ustr::Ustr, Val> {
    let name_bytes = info
        .entry
        .range(arena.len())
        .and_then(|range| arena.get(range))
        .unwrap_or_default();
    let name_str = if fields.escape_name {
        fshell_ls::utils::escape_name(name_bytes)
    } else {
        String::from_utf8_lossy(name_bytes).into_owned()
    };

    let is_dir = info.entry.is_dir();
    let mut map = fshell_core::FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    if let Some(directory) = fields.directory {
        map.insert(ustr::ustr("directory"), Val::String(directory.to_string()));
    }
    if fields.inode
        && let Some(meta) = &info.metadata
    {
        map.insert(ustr::ustr("inode"), Val::Int(meta.ino as i64));
    }
    map.insert(ustr::ustr("name"), Val::String(name_str));
    if let Some(depth) = depth {
        map.insert(ustr::ustr("depth"), Val::Int(depth as i64));
    }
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

        if fields.raw {
            map.insert(ustr::ustr("size"), Val::String(meta.size.to_string()));
        } else {
            map.insert(ustr::ustr("size"), Val::Int(saturating_i64(meta.size)));
        }
        if let Some(dt) = chrono::DateTime::from_timestamp(meta.mtime, 0) {
            map.insert(ustr::ustr("last_modified"), Val::DateTime(dt));
        }
        if fields.verbose {
            map.insert(
                ustr::ustr("permissions"),
                Val::String(format_permissions_from_mode(meta.mode)),
            );
        }
        if fields.with_target
            && let Some(target) = &meta.symlink_target
        {
            let target = if fields.escape_name {
                fshell_ls::utils::escape_name(target)
            } else {
                String::from_utf8_lossy(target).into_owned()
            };
            map.insert(ustr::ustr("target"), Val::String(target));
        }
        if fields.with_ownership {
            map.insert(ustr::ustr("links"), Val::Int(saturating_i64(meta.nlink)));
            map.insert(
                ustr::ustr("owner"),
                Val::String(
                    fshell_ls::utils::get_user_name(meta.uid, fields.user_cache).to_string(),
                ),
            );
            map.insert(
                ustr::ustr("group"),
                Val::String(
                    fshell_ls::utils::get_group_name(meta.gid, fields.group_cache).to_string(),
                ),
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
    cache: &mut HashMap<std::path::PathBuf, std::path::PathBuf>,
) -> std::path::PathBuf {
    cache
        .entry(path.to_path_buf())
        .or_insert_with(|| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
        .clone()
}

const INVALID_ENTRY_RANGE: &str = "ls: invalid directory entry range while walking recursively";

/// How far below its root a tree listing descends: `--depth` when given, and
/// never more than the direct renderer accepts.
fn tree_depth_limit(config: &fshell_ls::Config) -> Result<usize, Diagnostic> {
    let limit = config
        .tree_depth
        .unwrap_or(fshell_ls::tree::DEFAULT_TREE_DEPTH);
    if limit > fshell_ls::tree::MAX_TREE_DEPTH {
        return Err(Diagnostic::for_code(
            ErrorCode::IoError,
            format!(
                "ls: {}: tree depth exceeds the safe maximum of {}",
                fshell_ls::utils::escape_name(config.path.as_os_str().as_bytes()),
                fshell_ls::tree::MAX_TREE_DEPTH
            ),
        ));
    }
    Ok(limit)
}

/// The entries of `result`, the listing of the directory `below` names relative
/// to the walk's root, renamed by their path below the root, so a walk names a
/// descendant the way a person finds it.
fn named_below_root(
    result: &fshell_ls::ListResult,
    below: &std::path::Path,
) -> Result<(Vec<fshell_ls::FileInfo>, Vec<u8>), String> {
    let mut entries = Vec::with_capacity(result.entries.len());
    let mut arena = Vec::with_capacity(result.arena.len());
    for entry in &result.entries {
        let range = entry
            .entry
            .range(result.arena.len())
            .ok_or(INVALID_ENTRY_RANGE)?;
        let name = result.arena.get(range).ok_or(INVALID_ENTRY_RANGE)?;
        let path = below.join(OsStr::from_bytes(name));
        let bytes = path.as_os_str().as_bytes();
        let offset = arena.len();
        arena.extend_from_slice(bytes);
        let mut named = entry.clone();
        named.entry = fshell_ls::Entry::new(offset, bytes.len(), entry.entry.is_dir());
        entries.push(named);
    }
    Ok((entries, arena))
}

/// Whether a walk names the directory it read, or its parent, rather than an
/// entry below the root: those are listed but never descended into.
fn is_dot_entry(name: &[u8]) -> bool {
    name == b"." || name == b".." || name.ends_with(b"/.") || name.ends_with(b"/..")
}

/// One directory the walk has read and not finished: its entries, named below
/// the walk's root, and how far below the root they sit.
struct WalkFrame {
    entries: Vec<fshell_ls::FileInfo>,
    arena: Vec<u8>,
    depth: usize,
    /// How many of `entries` were already sent.
    next: usize,
}

/// A walk below the root of one operand: what it shares between the directories
/// it reads, and what it could not read.
struct Walk<'a> {
    config: &'a fshell_ls::Config,
    env: &'a Env,
    root: &'a std::path::Path,
    /// How far below the root, whose own entries are depth 0, the walk descends.
    max_depth: usize,
    canonical_cache: HashMap<PathBuf, PathBuf>,
    /// The directories already walked, so a cycle ends the descent.
    walked: HashSet<PathBuf>,
    git_status_cache: &'a mut fshell_ls::scan::GitStatusCache,
    failures: &'a mut Vec<Diagnostic>,
}

impl Walk<'_> {
    /// Send the entries below the root in the order a tree is read: each entry,
    /// then the entries of the directory it names, before its next sibling. A
    /// directory the walk cannot read is reported and the rest of the walk goes
    /// on; a cancelled pipeline stops it. Returns `false` when `emit` stopped
    /// taking entries.
    fn send<F>(&mut self, initial: fshell_ls::ListResult, emit: &mut F) -> Result<bool, String>
    where
        F: FnMut(&fshell_ls::FileInfo, &[u8], usize) -> bool,
    {
        let root = self.root.to_path_buf();
        self.walked
            .insert(canonicalize_cached(&root, &mut self.canonical_cache));
        let (entries, arena) = named_below_root(&initial, std::path::Path::new(""))?;
        let mut frames = vec![WalkFrame {
            entries,
            arena,
            depth: 0,
            next: 0,
        }];
        while let Some(mut frame) = frames.pop() {
            if self.env.pipeline_cancelled() {
                return Ok(true);
            }
            let Some(entry) = frame.entries.get(frame.next) else {
                continue;
            };
            frame.next += 1;
            let depth = frame.depth;
            let range = entry
                .entry
                .range(frame.arena.len())
                .ok_or(INVALID_ENTRY_RANGE)?;
            let name = frame.arena.get(range).ok_or(INVALID_ENTRY_RANGE)?;
            let child = (entry.entry.is_dir() && depth + 1 < self.max_depth && !is_dot_entry(name))
                .then(|| {
                    // The directory's path, and how the walk names it below the root.
                    (
                        self.root.join(OsStr::from_bytes(name)),
                        PathBuf::from(OsStr::from_bytes(name)),
                    )
                });
            if !emit(entry, &frame.arena, depth) {
                return Ok(false);
            }
            // The siblings still to come wait until the directory is walked.
            if frame.next < frame.entries.len() {
                frames.push(frame);
            }
            let Some((directory, below)) = child else {
                continue;
            };
            if let Some(descended) = self.descend(&directory, &below, depth + 1)? {
                frames.push(descended);
            }
        }
        Ok(true)
    }

    /// The entries of `directory`, `depth` levels below the root, or `None` when
    /// it was already walked, may not be read, or cannot be read.
    fn descend(
        &mut self,
        directory: &std::path::Path,
        below: &std::path::Path,
        depth: usize,
    ) -> Result<Option<WalkFrame>, String> {
        let canonical = canonicalize_cached(directory, &mut self.canonical_cache);
        if !self.walked.insert(canonical) || !self.env.may_read_dir(directory) {
            return Ok(None);
        }
        let mut sub_config = self.config.clone();
        sub_config.path = directory.to_path_buf();
        let listed =
            match fshell_ls::list_dir_with_git_status_cache(&sub_config, self.git_status_cache) {
                Ok(listed) => listed,
                Err(error) => {
                    self.failures.push(Diagnostic::from_io(
                        format!("ls: {}", sub_config.path.display()),
                        &error,
                    ));
                    return Ok(None);
                }
            };
        let (entries, arena) = named_below_root(&listed, below)?;
        Ok(Some(WalkFrame {
            entries,
            arena,
            depth,
            next: 0,
        }))
    }
}

/// A directory still to be listed: how it was spelled and where it is read.
struct Pending {
    name: Vec<u8>,
    path: PathBuf,
    /// The directories above it, tracked when links are followed so a cycle
    /// ends the descent.
    ancestors: Vec<PathBuf>,
}

fn write_stdout_bytes(bytes: &[u8]) -> Result<(), Diagnostic> {
    use std::io::Write;
    match std::io::stdout().lock().write_all(bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(error) => Err(Diagnostic::from_io(
            "ls: cannot write to stdout".to_string(),
            &error,
        )),
    }
}

/// Print the listing of `operands` the way `ls` does: files first, each
/// directory under a `name:` heading when more than one operand or `-R` calls
/// for headings, and an operand or directory that cannot be read reported
/// while the rest are listed.
fn list_directly(
    config: &fshell_ls::Config,
    operands: &[fshell_ls::scan::Operand],
    env: &Env,
) -> Result<(), Diagnostic> {
    use fshell_ls::scan::{GitStatusCache, list_operands};

    admit_operands(operands, env)?;

    let mut failures: Vec<Diagnostic> = Vec::new();
    let unreadable = |name: &[u8], error: &std::io::Error| {
        Diagnostic::from_io(
            format!("ls: {}", fshell_ls::utils::escape_name(name)),
            error,
        )
    };
    let mut git_status_cache = GitStatusCache::default();
    let listing = list_operands(config, operands, &mut git_status_cache);
    for failure in &listing.failures {
        failures.push(unreadable(&failure.name, &failure.error));
    }

    let render = |result: &fshell_ls::ListResult, config: &fshell_ls::Config| {
        fshell_ls::render(
            result,
            config,
            |p| env.may_read_dir(p),
            || env.pipeline_cancelled(),
        )
        .or_else(|error| match error.kind() {
            std::io::ErrorKind::BrokenPipe => Ok(()),
            _ => Err(error),
        })
    };

    let mut printed = false;
    if !listing.files.entries.is_empty() {
        render(&listing.files, config).map_err(|e| Diagnostic::from_io("ls".to_string(), &e))?;
        printed = true;
    }

    // Tree mode sets `recursive` to scan below the operands; its renderer
    // draws the levels itself.
    let recursive = config.recursive && !config.tree;
    let headings = recursive || operands.len() > 1;
    let mut pending: Vec<Pending> = listing
        .directories
        .into_iter()
        .rev()
        .map(|directory| Pending {
            name: directory.name,
            path: directory.scan,
            ancestors: Vec::new(),
        })
        .collect();
    while let Some(current) = pending.pop() {
        if env.pipeline_cancelled() {
            break;
        }
        if !env.may_read_dir(&current.path) {
            continue;
        }
        let mut dir_config = config.clone();
        dir_config.path = current.path.clone();
        let result =
            match fshell_ls::list_dir_with_git_status_cache(&dir_config, &mut git_status_cache) {
                Ok(result) => result,
                Err(error) => {
                    failures.push(unreadable(&current.name, &error));
                    continue;
                }
            };
        if printed {
            write_stdout_bytes(b"\n")?;
        }
        if headings {
            let mut heading =
                fshell_ls::utils::written_name(&current.name, config.escape_names).into_owned();
            heading.extend_from_slice(b":\n");
            write_stdout_bytes(&heading)?;
        }
        render(&result, &dir_config).map_err(|e| {
            Diagnostic::from_io(
                format!("ls: {}", fshell_ls::utils::escape_name(&current.name)),
                &e,
            )
        })?;
        printed = true;

        if !recursive {
            continue;
        }
        let mut ancestors = current.ancestors.clone();
        if config.dereference {
            ancestors.push(std::fs::canonicalize(&current.path).unwrap_or(current.path.clone()));
        }
        let mut children = Vec::new();
        for entry in &result.entries {
            let Some(name) = entry
                .entry
                .range(result.arena.len())
                .and_then(|range| result.arena.get(range))
            else {
                continue;
            };
            if !entry.entry.is_dir() || name == b"." || name == b".." {
                continue;
            }
            let path = current.path.join(OsStr::from_bytes(name));
            if config.dereference
                && std::fs::canonicalize(&path).is_ok_and(|real| ancestors.contains(&real))
            {
                failures.push(Diagnostic::for_code(
                    ErrorCode::IoError,
                    format!(
                        "ls: {}: directory causes a cycle",
                        fshell_ls::utils::escape_name(path.as_os_str().as_bytes())
                    ),
                ));
                continue;
            }
            let mut spelled = current.name.clone();
            if !spelled.ends_with(b"/") {
                spelled.push(b'/');
            }
            spelled.extend_from_slice(name);
            children.push(Pending {
                name: spelled,
                path,
                ancestors: ancestors.clone(),
            });
        }
        pending.extend(children.into_iter().rev());
    }

    // The last failure is the command's; the earlier ones are reported as
    // they were found.
    let Some(last) = failures.pop() else {
        return Ok(());
    };
    for failure in &failures {
        let _ = writeln!(std::io::stderr(), "{}", failure.message());
    }
    Err(last)
}

pub fn ls_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let mut config = ls_config(&args, env);
    let escape_records = env.presents_records();
    let with_target = config.verbose;
    let with_ownership = config.verbose;
    config.long_listing |= env.presents_long;
    let verbose = config.verbose || env.presents_long;
    let path_args: Vec<String> = args.rest().iter().map(Val::to_text).collect();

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

    let operands: Vec<fshell_ls::scan::Operand> = if path_args.is_empty() {
        vec![fshell_ls::scan::Operand {
            name: b".".to_vec(),
            path: env.cwd(),
        }]
    } else {
        path_args
            .iter()
            .map(|p| fshell_ls::scan::Operand {
                name: p.as_bytes().to_vec(),
                path: resolve_user_path(p, env),
            })
            .collect()
    };

    // Direct output mode: the bytes `ls` writes when nothing in the shell
    // renders them, for a pipe or a shell that does not present records.
    if env.writes_directly() && !env.presents_records() {
        fshell_core::debug_log!("ls_builtin: direct output mode");
        drop(tx);
        return list_directly(&config, &operands, env);
    }

    // A long or verbose listing carries the metadata its columns show, and
    // the grid's summary needs the bytes each entry holds.
    if with_ownership {
        config.long_listing = true;
    }
    if !env.is_captured && env.is_last_stage {
        config.verbose = true;
    }

    // Tree pipeline mode: a consumer that reads text gets the tree's lines;
    // a person gets the records of the walk, like any other listing.
    if config.tree && !env.presents_records() {
        let mut buf = Vec::new();
        for operand in &operands {
            let mut t_config = config.clone();
            t_config.path = operand.path.clone();
            t_config.escape_names = true;
            env.track_read(t_config.path.clone());
            env.enforce_capability("ls", CapAction::ReadDir(t_config.path.clone()))?;

            if operands.len() > 1 {
                buf.extend_from_slice(
                    format!("{}:\n", fshell_ls::utils::escape_name(&operand.name)).as_bytes(),
                );
            }

            fshell_ls::tree::render_tree(
                &t_config,
                &mut buf,
                |p| env.may_read_dir(p),
                || env.pipeline_cancelled(),
            )
            .map_err(|e| {
                fshell_core::diagnostic::Diagnostic::from_io(
                    format!("ls: {}", t_config.path.display()),
                    &e,
                )
            })?;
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

    // Structured output mode: the records of every operand, in the order the
    // operands were given, then a report for each that could not be listed.
    // The last failure is the command's own error; the engine reports it after
    // the records, so it is not sent again in the stream. Each record is sent as
    // it is found, so a large tree starts listing before it is walked.
    admit_operands(&operands, env)?;
    let named = operands.len() > 1 || config.recursive;
    let mut failures: Vec<Diagnostic> = Vec::new();
    let mut git_status_cache = fshell_ls::scan::GitStatusCache::default();
    let mut user_cache = fxhash::FxHashMap::default();
    let mut group_cache = fxhash::FxHashMap::default();
    for operand in &operands {
        if env.pipeline_cancelled() {
            break;
        }
        let mut t_config = config.clone();
        // A link to a directory is listed by what its target holds, as the
        // direct listing lists it, unless the words describe the link itself.
        t_config.path = match fshell_ls::scan::operand_directory(&t_config, &operand.path) {
            Ok(Some(directory)) => directory,
            Ok(None) => operand.path.clone(),
            Err(error) => {
                failures.push(Diagnostic::from_io(
                    format!("ls: {}", operand.path.display()),
                    &error,
                ));
                continue;
            }
        };
        let max_depth = if config.tree {
            tree_depth_limit(&t_config)?
        } else {
            usize::MAX
        };
        let result = if config.recursive {
            fshell_ls::list_dir_with_git_status_cache(&t_config, &mut git_status_cache)
        } else {
            fshell_ls::list_dir(&t_config)
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                failures.push(Diagnostic::from_io(
                    format!("ls: {}", t_config.path.display()),
                    &error,
                ));
                continue;
            }
        };
        let listed_itself = !result.directory_contents;
        // An operand listed as itself is the entry, not the group it heads.
        let directory = (named && !listed_itself).then(|| {
            if escape_records {
                fshell_ls::utils::escape_name(&operand.name)
            } else {
                String::from_utf8_lossy(&operand.name).into_owned()
            }
        });
        let mut fields = RecordFields {
            verbose,
            inode: config.show_inode,
            raw: config.raw,
            with_target,
            with_ownership,
            escape_name: escape_records,
            directory: directory.as_deref(),
            user_cache: &mut user_cache,
            group_cache: &mut group_cache,
        };
        let mut emit = |info: &fshell_ls::FileInfo, arena: &[u8], depth: usize| {
            let record = Val::Map(fileinfo_to_val_map(
                info,
                arena,
                config.tree.then_some(depth),
                &mut fields,
            ));
            tx.blocking_send(PipelinePayload::Data(Arc::new(record)))
                .is_ok()
        };
        let whole = if config.recursive && !listed_itself {
            let mut walk = Walk {
                config: &t_config,
                env,
                root: &t_config.path,
                max_depth,
                canonical_cache: HashMap::new(),
                walked: HashSet::new(),
                git_status_cache: &mut git_status_cache,
                failures: &mut failures,
            };
            walk.send(result, &mut emit)?
        } else {
            let mut entries = result.entries;
            let mut arena = result.arena;
            if listed_itself {
                name_after_operand(&mut entries, &mut arena, &operand.name);
            }
            entries.iter().all(|info| emit(info, &arena, 0))
        };
        if !whole {
            return Ok(());
        }
    }

    let Some(last) = failures.pop() else {
        return Ok(());
    };
    for failure in failures {
        if tx
            .blocking_send(PipelinePayload::diagnostic(failure))
            .is_err()
        {
            break;
        }
    }
    Err(last)
}

/// Track every operand for the capabilities it needs, refusing the listing when
/// the sandbox does not allow reading one of them.
fn admit_operands(operands: &[fshell_ls::scan::Operand], env: &Env) -> Result<(), Diagnostic> {
    for operand in operands {
        env.track_read(operand.path.clone());
        env.enforce_capability("ls", CapAction::ReadDir(operand.path.clone()))?;
    }
    Ok(())
}

/// Name the entry a listing read as itself carries after the operand the user
/// wrote: the path an operand resolves to is not what `ls` prints for it.
fn name_after_operand(entries: &mut [fshell_ls::FileInfo], arena: &mut Vec<u8>, name: &[u8]) {
    let Some(entry) = entries.first_mut() else {
        return;
    };
    let start = arena.len();
    arena.extend_from_slice(name);
    entry.entry = fshell_ls::Entry::new(start, name.len(), entry.entry.is_dir());
}

fn cd_change_dir(target: &std::path::Path, env: &Env) -> Result<(), Diagnostic> {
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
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

    let target_path = std::fs::canonicalize(&resolved_raw).map_err(|e| {
        Diagnostic::from_io(format!("cd: {}", raw_path.display()), &e).maybe_with_span(span)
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let mut vars = env.vars.write();

    let mut stack = match vars.get("DIRSTACK") {
        Some(Val::List(list)) => list.clone(),
        _ => Vec::new(),
    };

    let current_dir = env.cwd();

    if let Some(target_arg) = args.operand("DIRECTORY").map(Val::to_text) {
        let target = std::fs::canonicalize(resolve_user_path(&target_arg, env)).map_err(|e| {
            fshell_core::diagnostic::Diagnostic::from_io(format!("pushd: {}", target_arg), &e)
        })?;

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
                return Err(Diagnostic::for_code(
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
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
            return Err(Diagnostic::for_code(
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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

fn send_dir_stack(env: &Env, tx: &PipeSender) -> Result<(), Diagnostic> {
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
        input: fshell_engine::InputPreference::Either,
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
        input: fshell_engine::InputPreference::Either,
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
) -> Result<Vec<PathBuf>, Diagnostic> {
    let mut canonical = Vec::new();
    for p in paths {
        let raw = resolve_user_path(p, env);
        let path = std::fs::canonicalize(&raw)
            .map_err(|e| Diagnostic::from_io(format!("{cmd}: {p}"), &e))?;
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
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
                        .send(PipelinePayload::diagnostic(
                            Diagnostic::for_code(
                                ErrorCode::IoError,
                                format!("Failed to open file {path:?}: {e}"),
                            )
                            .maybe_with_span(span),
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
                            .send(PipelinePayload::diagnostic(
                                Diagnostic::for_code(
                                    ErrorCode::IoError,
                                    format!("Error reading {path:?}: {e}"),
                                )
                                .maybe_with_span(span),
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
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
                        .send(PipelinePayload::diagnostic(
                            Diagnostic::for_code(
                                ErrorCode::IoError,
                                format!("Failed to open file {path:?}: {e}"),
                            )
                            .maybe_with_span(span),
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
                            .send(PipelinePayload::diagnostic(
                                Diagnostic::for_code(
                                    ErrorCode::IoError,
                                    format!("Error reading {path:?}: {e}"),
                                )
                                .maybe_with_span(span),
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
            input: "printf 'a\\na\\nb\\nb\\nc\\n' | uniq",
            explanation: "One of each run: a, b, c.",
        },
        Example {
            input: "printf 'a\\na\\nb\\nc\\nc\\n' | uniq -d",
            explanation: "Only the lines that repeat: a, c.",
        },
        Example {
            input: "printf 'a\\na\\nb\\n' | uniq -c",
            explanation: "Each line with its count.",
        },
    ],
    related: &["sort", "head", "tail"],
    contract: Contract {
        input: fshell_engine::InputPreference::Either,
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
                    PipelinePayload::Control(_) => return Ok(()),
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
            PipelinePayload::Control(_) => String::new(),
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
    span: Option<Span>,
) -> Result<(), Diagnostic> {
    let config = UniqArgs::from_arguments(&args);

    let canonical_input = if let Some(ref p) = config.input_file {
        let raw = resolve_user_path(p, env);
        let path = std::fs::canonicalize(&raw)
            .map_err(|e| Diagnostic::from_io(format!("uniq: {p}"), &e))?;
        check_read_file(env, "uniq", path.clone())?;
        Some(path)
    } else {
        None
    };

    let canonical_output = if let Some(ref p) = config.output_file {
        let raw = resolve_user_path(p, env);
        let path = if raw.exists() {
            std::fs::canonicalize(&raw)
                .map_err(|e| Diagnostic::from_io(format!("uniq: {p}"), &e))?
        } else if let Some(parent) = raw.parent() {
            let canon_parent = std::fs::canonicalize(parent)
                .map_err(|e| Diagnostic::from_io(format!("uniq: {p}"), &e))?;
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
                        .send(PipelinePayload::diagnostic(
                            Diagnostic::for_code(
                                ErrorCode::IoError,
                                format!("Failed to create output file {:?}: {}", out_path, e),
                            )
                            .maybe_with_span(span),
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
                        .send(PipelinePayload::diagnostic(
                            Diagnostic::for_code(
                                ErrorCode::IoError,
                                format!("Failed to read file {:?}: {}", in_path, e),
                            )
                            .maybe_with_span(span),
                        ))
                        .await;
                    return;
                }
            }
        } else if let Some(mut rx) = in_rx {
            while let Some(payload) = rx.recv().await {
                if let PipelinePayload::Control(s) = payload {
                    if tx.send(PipelinePayload::Control(s)).await.is_err() {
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
            // A line read from the terminal needs its own discipline: the
            // session holds it raw for the line editor, which is not reading
            // while this command runs.
            let cooked = match fshell_engine::cook_terminal_for_reading() {
                Ok(cooked) => cooked,
                Err(error) => {
                    let _ = tx
                        .send(PipelinePayload::diagnostic(
                            Diagnostic::from_io("uniq: cannot prepare the terminal", &error)
                                .maybe_with_span(span),
                        ))
                        .await;
                    return;
                }
            };
            let stdin = tokio::io::stdin();
            let reader = tokio::io::BufReader::new(stdin);
            let mut lines = reader.lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let payload = PipelinePayload::Data(Arc::new(Val::String(line)));
                if engine.feed(payload).await.is_err() {
                    return;
                }
            }
            drop(cooked);
        }

        let _ = engine.finish().await;
    });

    Ok(())
}

pub static ECHO: CommandSpec = CommandSpec {
    name: "echo",
    aliases: &[],
    summary: "Print its arguments",
    description: "Prints its arguments separated by spaces and ends the line. Leading words made only of \\
        `n`, `e` and `E` after a dash are options, as in bash: `-n` leaves the line \\
        unended, `-e` interprets backslash escapes and `-E` stops interpreting them. Any \\
        other word, `--help` included, is printed.",
    signature: Signature {
        rest: Some(Positional {
            name: "WORD",
            kind: ValueKind::Any,
            description: "A value to print",
            required: false,
        }),
        options: OptionSyntax::Verbatim,
        ..Signature::NONE
    },
    examples: &[
        Example {
            input: "echo -n 'no newline'",
            explanation: "Print without ending the line.",
        },
        Example {
            input: "echo -e 'a\\tb'",
            explanation: "Print `a`, a tab and `b`.",
        },
    ],
    related: &["printf"],
    contract: Contract {
        query: true,
        ..Contract::NONE
    },
};

pub fn echo_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    _env: &Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let args = args.rest();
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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
        let mut m = indexmap::IndexMap::with_hasher(fxhash::FxBuildHasher::default());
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
            let Ok(stmts) = fshell_core::Parser::new(source)
                .with_source(std::sync::Arc::new(
                    fshell_core::span::SourceFile::internal(source.as_str()),
                ))
                .parse_statements()
            else {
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let make_parents = args.flag("parents");
    for directory in args.rest() {
        let path = resolve_user_path(&directory.to_text(), env);
        env.enforce_capability("mkdir", CapAction::WriteDir(path.clone()))?;

        if make_parents {
            std::fs::create_dir_all(&path).map_err(|e| {
                Diagnostic::from_io(
                    format!("mkdir: cannot create directory '{}'", path.display()),
                    &e,
                )
            })?;
        } else {
            std::fs::create_dir(&path).map_err(|e| {
                Diagnostic::from_io(
                    format!("mkdir: cannot create directory '{}'", path.display()),
                    &e,
                )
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    for file in file_operands(&args) {
        let path = resolve_user_path(&file, env);
        env.enforce_capability("touch", CapAction::WriteFile(path.clone()))?;

        if path.exists() {
            touch_existing_file(&path).map_err(|e| {
                fshell_core::diagnostic::Diagnostic::from_io(
                    format!("touch: cannot set times for '{}'", path.display()),
                    &e,
                )
            })?;
        } else {
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&path)
                .map_err(|e| {
                    fshell_core::diagnostic::Diagnostic::from_io(
                        format!("touch: cannot create file '{}'", path.display()),
                        &e,
                    )
                })?;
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
        input: fshell_engine::InputPreference::Either,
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
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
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
            let fail = |error: &std::io::Error, message: String| {
                let code = if error.kind() == std::io::ErrorKind::IsADirectory {
                    ErrorCode::IsDirectory
                } else {
                    ErrorCode::FileNotFound
                };
                env_clone.record_command_failure(Diagnostic::for_code(code, message))
            };
            let path = resolve_user_path(&path_str, &env_clone);
            if let Err(error) = check_read_file(&env_clone, "cat", path.clone()) {
                // A capability denial is the shell's decision, not a missing
                // file: it keeps its code and stops the command.
                let abort = matches!(
                    env_clone.classify(&error).class,
                    fshell_core::diagnostic::FailureClass::Engine
                );
                let _ = tx_clone.send(PipelinePayload::diagnostic(error)).await;
                if abort {
                    return;
                }
                continue;
            }
            let file = match tokio::fs::File::open(&path).await {
                Ok(file) => file,
                Err(e) => {
                    let diag = fail(
                        &e,
                        format!(
                            "cat: {path_str}: {}",
                            fshell_core::diagnostic::os_message(&e)
                        ),
                    );
                    let _ = tx_clone.send(PipelinePayload::diagnostic(diag)).await;
                    continue;
                }
            };
            if let Err(e) = send_file(file, &tx_clone, &env_clone).await {
                let diag = fail(
                    &e,
                    format!(
                        "cat: {path_str}: {}",
                        fshell_core::diagnostic::os_message(&e)
                    ),
                );
                let _ = tx_clone.send(PipelinePayload::diagnostic(diag)).await;
            }
        }
    });

    Ok(())
}

/// Stream a file as the bytes it holds; a downstream stage that reads records
/// decodes them at the edge, whoever wrote them.
async fn send_file(file: tokio::fs::File, tx: &PipeSender, env: &Env) -> std::io::Result<()> {
    use std::sync::atomic::Ordering;
    use tokio::io::AsyncReadExt;
    let cancelled = || env.job_control.cancellation.load(Ordering::Acquire);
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

#[cfg(test)]
mod tests {
    use super::{LS, Presentation, Walk, ls_config, ls_presentation};
    use fshell_core::Val;
    use fshell_engine::Env;
    use fshell_engine::command::Invocation;
    use std::collections::{HashMap, HashSet};

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter()
            .map(|arg| Val::String((*arg).to_string()))
            .collect()
    }

    /// The configuration the listing's own words ask for.
    fn listing_config(args: &[&str], env: &Env) -> fshell_ls::Config {
        match LS
            .parse(&words(args))
            .expect("the words are the listing's own")
        {
            Invocation::Run(arguments) => ls_config(&arguments, env),
            Invocation::Help(_) => unreachable!("the listing's own words ask for no help"),
        }
    }

    /// A pipeline that is cancelled stops the walk where it is: nothing more is
    /// sent and stopping early is not reported as a failure.
    #[test]
    fn a_cancelled_walk_stops_without_a_failure() {
        let directory = tempfile::tempdir().expect("create the walk fixture");
        std::fs::write(directory.path().join("one.txt"), b"one").expect("write the walk fixture");
        std::fs::create_dir(directory.path().join("two")).expect("create the nested directory");
        let env = Env::for_command();
        let mut config = listing_config(&["--tree"], &env);
        config.path = directory.path().to_path_buf();
        let initial = fshell_ls::list_dir(&config).expect("list the walk's root");
        env.request_shell_cancellation();

        let mut git_status_cache = fshell_ls::scan::GitStatusCache::default();
        let mut failures = Vec::new();
        let mut sent = 0;
        let mut emit = |_: &fshell_ls::FileInfo, _: &[u8], _: usize| {
            sent += 1;
            true
        };
        let mut walk = Walk {
            config: &config,
            env: &env,
            root: directory.path(),
            max_depth: config
                .tree_depth
                .unwrap_or(fshell_ls::tree::DEFAULT_TREE_DEPTH),
            canonical_cache: HashMap::new(),
            walked: HashSet::new(),
            git_status_cache: &mut git_status_cache,
            failures: &mut failures,
        };
        let whole = walk
            .send(initial, &mut emit)
            .expect("a cancelled walk is not an error");
        assert!(whole, "the caller may go on to its next operand");
        assert_eq!(sent, 0, "a cancelled walk sends no entry");
        assert!(failures.is_empty(), "stopping early is no failure");
    }

    /// The presentation hint reads the words `ls` was given: a single-column
    /// flag or a recursive listing asks for one entry per line, `--tree` for
    /// the indented tree whatever else was given, and a command line the
    /// signature does not admit leaves the default grid.
    #[test]
    fn the_listing_form_comes_from_the_listing_flags() {
        let one_per_line = Presentation::Listing {
            one_per_line: true,
            tree: false,
        };
        let grid = Presentation::Listing {
            one_per_line: false,
            tree: false,
        };
        let tree = Presentation::Listing {
            one_per_line: false,
            tree: true,
        };
        assert_eq!(ls_presentation(&words(&["-1"])), one_per_line);
        assert_eq!(ls_presentation(&words(&["-1a"])), one_per_line);
        assert_eq!(ls_presentation(&words(&["-R"])), one_per_line);
        assert_eq!(
            ls_presentation(&words(&["--format=single-column"])),
            one_per_line
        );
        assert_eq!(
            ls_presentation(&words(&["--format", "single-column"])),
            one_per_line
        );
        assert_eq!(ls_presentation(&words(&["--tree"])), tree);
        assert_eq!(ls_presentation(&words(&["--tree", "-1"])), tree);
        assert_eq!(ls_presentation(&words(&["--tree", "-R"])), tree);
        assert_eq!(ls_presentation(&[]), grid);
        assert_eq!(ls_presentation(&words(&["-a"])), grid);
        assert_eq!(ls_presentation(&words(&["-F"])), grid);
    }
}
