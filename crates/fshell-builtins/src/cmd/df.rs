// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! `df`: filesystem space, as records or as a terminal table.
//!
//! Records always carry every field; the flags only shape the table, so a
//! pipeline never loses a column because the interactive form asked for fewer.

use crate::utils::saturating_i64;
use fshell_core::Val;
use fshell_core::diagnostic::ErrorCode;
use fshell_core::span::Span;
use fshell_core::{Diagnostic, FxIndexMap};
use fshell_disk::Space;
use fshell_disk::human::{blocks_kib, human_size};
use fshell_engine::command::{
    Arguments, CommandSpec, Contract, Example, Flag, Positional, Shadowing, Signature, ValueKind,
};
use fshell_engine::{CapAction, Env, PipeSender, PipeStream, PipelinePayload};
use std::cmp::max;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Arc;
use ustr::ustr;

/// A parsed `df` invocation.
#[derive(Clone, Debug, Default)]
pub struct DfArgs {
    pub paths: Vec<String>,
    pub human: bool,
    pub inodes: bool,
    pub fstype: bool,
    pub all: bool,
}

impl DfArgs {
    fn from_arguments(args: &Arguments) -> Self {
        DfArgs {
            paths: args.rest().iter().map(Val::to_text).collect(),
            human: args.flag("human-readable"),
            inodes: args.flag("inodes"),
            fstype: args.flag("print-type"),
            all: args.flag("all"),
        }
    }
}

pub static DF: CommandSpec = CommandSpec {
    name: "df",
    aliases: &[],
    summary: "Report file system space",
    description: "Reports the size, use and free space of the file system each PATH \
        is on, or of every mounted one. At a terminal it shows those records as a \
        table; read directly (redirected, or in a shell that does not present \
        records) it prints its own table; in a pipeline it emits a record per file \
        system with every field, sizes in bytes, whatever the flags, which only \
        shape the table.",
    notes: include_str!("../notes/df.md"),
    signature: Signature {
        flags: &[
            Flag::switch(
                "human-readable",
                Some('h'),
                Some("human-readable"),
                "Print sizes such as 4.0K and 23M",
            ),
            Flag::switch(
                "inodes",
                Some('i'),
                Some("inodes"),
                "Print inode use instead of blocks",
            ),
            Flag::switch(
                "print-type",
                Some('T'),
                Some("print-type"),
                "Print each file system's type",
            ),
            Flag::switch(
                "all",
                Some('a'),
                Some("all"),
                "Include pseudo, duplicate and inaccessible file systems",
            ),
            Flag::switch(
                "portability",
                Some('P'),
                None,
                "Use the POSIX output format, which the table already is",
            ),
        ],
        rest: Some(Positional {
            name: "PATH",
            kind: ValueKind::Path,
            description: "",
            required: false,
        }),
        ..Signature::NONE
    },
    examples: &[Example {
        input: "df | filter use_percent > 90 | map mount use_percent",
        explanation: "File systems more than nine-tenths full.",
    }],
    related: &["du"],
    contract: Contract {
        query: true,
        shadows: Some(Shadowing::NONE),
        word_arguments: true,
        schema: Some(crate::schema::df_schema),
        ..Contract::NONE
    },
};

/// `df` rounds usage up, so a filesystem with any data in use never reports 0%.
fn percent(used: u64, available: u64) -> u64 {
    let usable = used.saturating_add(available);
    if usable == 0 {
        return 0;
    }
    u64::try_from((u128::from(used) * 100).div_ceil(u128::from(usable))).unwrap_or(100)
}

fn inodes_used(space: &Space) -> u64 {
    space.inodes_total.saturating_sub(space.inodes_free)
}

fn space_record(space: &Space) -> Val {
    let mut map = FxIndexMap::with_hasher(fxhash::FxBuildHasher::default());
    map.insert(ustr("filesystem"), Val::String(space.source.clone()));
    map.insert(
        ustr("mount"),
        Val::String(space.mount.display().to_string()),
    );
    map.insert(ustr("type"), Val::String(space.fstype.clone()));
    map.insert(ustr("size"), Val::Int(saturating_i64(space.total)));
    map.insert(ustr("used"), Val::Int(saturating_i64(space.used)));
    map.insert(ustr("available"), Val::Int(saturating_i64(space.available)));
    map.insert(
        ustr("use_percent"),
        Val::Int(saturating_i64(percent(space.used, space.available))),
    );
    map.insert(ustr("inodes"), Val::Int(saturating_i64(space.inodes_total)));
    map.insert(
        ustr("inodes_used"),
        Val::Int(saturating_i64(inodes_used(space))),
    );
    map.insert(
        ustr("inodes_free"),
        Val::Int(saturating_i64(space.inodes_free)),
    );
    map.insert(
        ustr("inode_percent"),
        Val::Int(saturating_i64(percent(
            inodes_used(space),
            space.inodes_free,
        ))),
    );
    map.insert(ustr("read_only"), Val::Bool(space.read_only));
    Val::Map(map)
}

struct Table {
    headers: Vec<&'static str>,
    /// Columns rendered right-aligned.
    numeric: Vec<bool>,
    rows: Vec<Vec<String>>,
}

impl Table {
    fn render(&self) -> String {
        let mut widths: Vec<usize> = self.headers.iter().map(|h| h.len()).collect();
        for row in &self.rows {
            for (index, cell) in row.iter().enumerate() {
                if let Some(width) = widths.get_mut(index) {
                    *width = max(*width, cell.chars().count());
                }
            }
        }
        let mut out = String::new();
        let last = self.headers.len().saturating_sub(1);
        for (index, header) in self.headers.iter().enumerate() {
            push_cell(
                &mut out,
                header,
                widths[index],
                self.numeric[index],
                index,
                index == last,
            );
        }
        out.push('\n');
        for row in &self.rows {
            for (index, cell) in row.iter().enumerate() {
                push_cell(
                    &mut out,
                    cell,
                    widths[index],
                    self.numeric[index],
                    index,
                    index == last,
                );
            }
            out.push('\n');
        }
        out
    }
}

fn push_cell(out: &mut String, cell: &str, width: usize, numeric: bool, index: usize, last: bool) {
    let gap = if index > 0 { " " } else { "" };
    // The final column ends the line, so padding it would only add trailing
    // whitespace.
    let fill = if last {
        0
    } else {
        width.saturating_sub(cell.chars().count())
    };
    if numeric {
        let _ = write!(out, "{gap}{}{cell}", " ".repeat(fill));
    } else {
        let _ = write!(out, "{gap}{cell}{}", " ".repeat(fill));
    }
}

fn table(spaces: &[Space], args: &DfArgs) -> Table {
    let mut headers = vec!["Filesystem"];
    let mut numeric = vec![false];
    if args.fstype {
        headers.push("Type");
        numeric.push(false);
    }
    if args.inodes {
        headers.extend(["Inodes", "IUsed", "IFree", "IUse%"]);
    } else {
        headers.extend([
            if args.human { "Size" } else { "1K-blocks" },
            "Used",
            "Avail",
            "Use%",
        ]);
    }
    numeric.extend([true, true, true, true]);
    headers.push("Mounted on");
    numeric.push(false);

    let rows = spaces
        .iter()
        .map(|space| {
            let mut row = vec![space.source.clone()];
            if args.fstype {
                row.push(space.fstype.clone());
            }
            if args.inodes {
                row.extend([
                    space.inodes_total.to_string(),
                    inodes_used(space).to_string(),
                    space.inodes_free.to_string(),
                ]);
            } else {
                row.extend([
                    size_cell(space.total, args.human),
                    size_cell(space.used, args.human),
                    size_cell(space.available, args.human),
                ]);
            }
            let used = if args.inodes {
                percent(inodes_used(space), space.inodes_free)
            } else {
                percent(space.used, space.available)
            };
            row.push(format!("{used}%"));
            row.push(space.mount.display().to_string());
            row
        })
        .collect();

    Table {
        headers,
        numeric,
        rows,
    }
}

fn size_cell(bytes: u64, human: bool) -> String {
    if human {
        human_size(bytes)
    } else {
        blocks_kib(bytes).to_string()
    }
}

/// `df [OPTION]... [PATH]...`
pub async fn df_builtin(
    _in_rx: Option<PipeStream>,
    args: Arguments,
    env: Env,
    tx: PipeSender,
    _span: Option<Span>,
) -> Result<(), Diagnostic> {
    let parsed = DfArgs::from_arguments(&args);

    let paths: Vec<PathBuf> = parsed
        .paths
        .iter()
        .map(|path| crate::utils::resolve_user_path(path, &env))
        .collect();
    for path in &paths {
        env.enforce_capability("df", CapAction::ReadDir(path.clone()))?;
        env.track_read(path.clone());
    }

    let (spaces, failures) = tokio::task::spawn_blocking(move || {
        let mut spaces = Vec::new();
        let mut failures: Vec<String> = Vec::new();
        if paths.is_empty() {
            match fshell_disk::filesystems() {
                Ok(mounted) => spaces = mounted,
                Err(error) => failures.push(format!("cannot read the mount table: {error}")),
            }
        } else {
            for path in &paths {
                match fshell_disk::space(path) {
                    Ok(space) => spaces.push(space),
                    Err(error) => failures.push(format!("{}: {error}", path.display())),
                }
            }
        }
        (spaces, failures)
    })
    .await
    .map_err(|error| {
        Diagnostic::for_code(
            ErrorCode::General,
            format!("df: the measurement task stopped: {error}"),
        )
    })?;

    // A size-less pseudo filesystem carries no space to report, exactly like
    // `df`; `--all` keeps it in the listing.
    let spaces: Vec<Space> = if parsed.all {
        spaces
    } else {
        spaces.into_iter().filter(|space| space.total > 0).collect()
    };

    if env.writes_directly() && !env.presents_records() {
        crate::utils::write_stdout(&table(&spaces, &parsed).render())?;
    } else {
        for space in &spaces {
            if tx
                .send(PipelinePayload::Data(Arc::new(space_record(space))))
                .await
                .is_err()
            {
                return Ok(());
            }
        }
    }

    if failures.is_empty() {
        return Ok(());
    }
    Err(Diagnostic::command(
        ErrorCode::CommandFailed,
        format!("df: {}", failures.join("\ndf: ")),
    )
    .with_status(fshell_core::diagnostic::ExitStatus::new(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(args: &[&str]) -> Vec<Val> {
        args.iter().map(|a| Val::String((*a).to_string())).collect()
    }

    fn space(total: u64, free: u64, available: u64) -> Space {
        Space {
            source: "/dev/disk1s1".to_string(),
            mount: PathBuf::from("/"),
            fstype: "apfs".to_string(),
            total,
            free,
            available,
            used: total - free,
            inodes_total: 100,
            inodes_free: 25,
            inodes_available: 25,
            read_only: false,
        }
    }

    #[test]
    fn usage_percentages_round_up_like_df() {
        assert_eq!(percent(0, 100), 0);
        assert_eq!(percent(1, 99), 1);
        assert_eq!(percent(53, 47), 53);
        assert_eq!(percent(100, 0), 100);
    }

    #[test]
    fn table_columns_follow_the_requested_view() {
        let spaces = [space(1000 * 1024, 400 * 1024, 300 * 1024)];
        let plain = table(&spaces, &DfArgs::default());
        assert_eq!(
            plain.headers,
            vec![
                "Filesystem",
                "1K-blocks",
                "Used",
                "Avail",
                "Use%",
                "Mounted on"
            ]
        );
        assert_eq!(plain.rows[0][1], "1000");
        assert_eq!(plain.rows[0][4], "67%");

        let human = table(
            &spaces,
            &DfArgs {
                human: true,
                fstype: true,
                ..DfArgs::default()
            },
        );
        assert_eq!(
            human.headers,
            vec![
                "Filesystem",
                "Type",
                "Size",
                "Used",
                "Avail",
                "Use%",
                "Mounted on"
            ]
        );
        assert_eq!(human.rows[0][2], "1000K");

        let inodes = table(
            &spaces,
            &DfArgs {
                inodes: true,
                ..DfArgs::default()
            },
        );
        assert_eq!(inodes.rows[0][1], "100");
        assert_eq!(inodes.rows[0][2], "75");
        assert_eq!(inodes.rows[0][4], "75%");
    }

    #[test]
    fn the_rendered_table_is_aligned_and_single_line_per_filesystem() {
        let spaces = [
            space(1000 * 1024, 400 * 1024, 300 * 1024),
            Space {
                mount: PathBuf::from("/Volumes/very/long/mount"),
                ..space(2048 * 1024, 0, 2048 * 1024)
            },
        ];
        let rendered = table(&spaces, &DfArgs::default()).render();
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 3, "header plus one row per filesystem");
        let mount_column = lines[0].find("Mounted on").expect("mount header");
        assert_eq!(&lines[1][mount_column..], "/");
        assert_eq!(&lines[2][mount_column..], "/Volumes/very/long/mount");
        assert!(
            !rendered.contains(" \n"),
            "no trailing whitespace: {rendered:?}"
        );
    }

    #[test]
    #[expect(
        clippy::panic,
        reason = "a record that is not a map makes the assertion meaningless"
    )]
    fn records_carry_every_field_regardless_of_the_view_flags() {
        let Val::Map(record) = space_record(&space(1000 * 1024, 400 * 1024, 300 * 1024)) else {
            panic!("space records are maps");
        };
        for field in [
            "filesystem",
            "mount",
            "type",
            "size",
            "used",
            "available",
            "use_percent",
            "inodes",
            "inodes_used",
            "inodes_free",
            "inode_percent",
            "read_only",
        ] {
            assert!(record.contains_key(&ustr(field)), "missing {field}");
        }
    }

    #[test]
    fn flags_and_paths_parse_together() -> Result<(), &'static str> {
        let Ok(fshell_engine::command::Invocation::Run(arguments)) =
            DF.parse(&words(&["-hi", "/", "/tmp"]))
        else {
            return Err("df -hi is not admitted");
        };
        let parsed = DfArgs::from_arguments(&arguments);
        assert!(parsed.human);
        assert!(parsed.inodes);
        assert_eq!(parsed.paths, vec!["/".to_string(), "/tmp".to_string()]);
        Ok(())
    }

    #[test]
    fn an_unimplemented_option_is_rejected_so_the_utility_gets_it() {
        assert!(DF.parse(&words(&["-B1M"])).is_err());
        assert!(DF.parse(&words(&["--output=size"])).is_err());
    }
}
