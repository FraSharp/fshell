// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! The `ls` specification and the listing layout it asks for.

use fshell_core::Val;
use fshell_engine::command::{
    Choice, CommandSpec, Contract, Example, Flag, FlagValue, Invocation, Positional, Presentation,
    Shadowing, Signature, Value, ValueKind,
};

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
    notes: include_str!("../../notes/ls.md"),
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
pub(super) fn ls_presentation(args: &[Val]) -> Presentation {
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
