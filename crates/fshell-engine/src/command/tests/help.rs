// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Tests for the help text a specification renders.

use super::tests::{FILE, WHEN, spec};
use super::*;

#[test]
fn help_text_renders_every_part_of_the_specification() {
    static DOCUMENTED: CommandSpec = CommandSpec {
        summary: "Show the first lines",
        description: "Stops early.",
        notes: "",
        examples: &[Example {
            input: "head -3 f",
            explanation: "Three lines.",
        }],
        ..spec(
            "head",
            Signature {
                flags: &[Flag {
                    id: "color",
                    short: None,
                    long: Some("color"),
                    aliases: &[],
                    value: FlagValue::Optional {
                        value: Value {
                            name: "WHEN",
                            kind: ValueKind::Choice(WHEN),
                        },
                        bare: "always",
                    },
                    description: "Colour output",
                }],
                rest: Some(Positional {
                    description: "Files to read",
                    ..FILE
                }),
                ..Signature::NONE
            },
        )
    };
    assert_eq!(
        DOCUMENTED.help_text(),
        "head - Show the first lines\n\
         \n\
         Usage: head [OPTION]... [FILE]...\n\
         \n\
         Examples:\n\
         \x20 head -3 f\n\
         \x20   Three lines.\n\
         \n\
         Stops early.\n\
         \n\
         Arguments:\n\
         \x20 --color[=WHEN]  Colour output (always, never)\n\
         \x20 FILE            Files to read\n"
    );
}

static WRAPPED: CommandSpec = CommandSpec {
    summary: "Sort records by a field",
    description: "Sorts the records of a pipeline by the field a key names, descending \
        with the reverse switch, and carries the details of every record through \
        unchanged so that a following stage reads them whole.",
    notes: "",
    examples: &[
        Example {
            input: "ls | sort size desc",
            explanation: "Every entry, largest first, with the details.",
        },
        Example {
            input: "ps | sort pid",
            explanation: "The processes in pid order.",
        },
    ],
    signature: Signature {
        flags: &[
            Flag::switch("all", Some('a'), Some("all"), "Include every record"),
            Flag {
                id: "key",
                short: Some('k'),
                long: Some("key"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "FIELD",
                    kind: ValueKind::Text,
                }),
                description: "The field to sort by",
            },
            Flag {
                id: "spread",
                short: None,
                long: Some("a-very-long-option-name-taking-a-value"),
                aliases: &[],
                value: FlagValue::Required(Value {
                    name: "VALUE",
                    kind: ValueKind::Text,
                }),
                description: "An option whose form leaves no room beside it",
            },
        ],
        positionals: &[Positional {
            name: "FIELD",
            description: "A field to sort by",
            kind: ValueKind::Text,
            required: false,
        }],
        subcommands: &[CommandSpec {
            summary: "List the fields",
            ..spec("list", Signature::NONE)
        }],
        subcommand_optional: true,
        ..Signature::NONE
    },
    ..spec("sort", Signature::NONE)
};

#[test]
fn help_leads_with_the_name_and_usage_then_examples_and_the_rest() {
    for (text, width) in [
        (WRAPPED.help_text_at(80), 80usize),
        (WRAPPED.help_text_at(30), 30),
    ] {
        let position = |needle: &str| text.find(needle).expect(needle);
        assert!(position("sort - Sort records by a field") < position("Usage:"));
        assert!(position("Usage:") < position("Examples:"));
        assert!(position("Examples:") < position("Sorts the records"));
        assert!(position("Sorts the records") < position("Arguments:"));
        assert!(position("Arguments:") < position("Commands:"));
        assert!(text.contains("details"), "a word was split:\n{text}");
        assert!(!text.contains("detai ls"), "a word was split:\n{text}");
        for example in WRAPPED.examples {
            assert!(text.contains(example.input), "{text}");
            if width == 80 {
                assert!(text.contains(example.explanation), "{text}");
            }
        }
        for flag in WRAPPED.signature.flags {
            let forms = flag.forms();
            if forms.chars().count() + 2 <= width {
                assert!(text.contains(&forms), "{forms:?} is missing from:\n{text}");
            }
        }
        for line in text.lines() {
            assert!(
                line.chars().count() <= width,
                "{line:?} is wider than {width} columns"
            );
        }
    }
}

/// Help shows every example a specification gives: the line as it is written
/// and what it teaches, at the width a plain document is laid out at.
#[test]
fn help_shows_every_example_a_specification_gives() {
    let text = WRAPPED.help_text_at(DEFAULT_HELP_WIDTH);
    for example in WRAPPED.examples {
        assert!(text.contains(example.input), "{text}");
        assert!(text.contains(example.explanation), "{text}");
    }
    assert!(
        !spec("head", Signature::NONE)
            .help_text()
            .contains("Examples:")
    );
}

#[test]
fn help_sizes_the_option_column_to_its_content_and_stacks_a_long_form() {
    let wide = WRAPPED.help_text_at(80);
    let inline = format!("  -a, --all{}  Include every record", " ".repeat(12));
    assert!(wide.contains(&inline), "{wide}");
    assert!(
        wide.contains(
            "  --a-very-long-option-name-taking-a-value VALUE\n\
             \x20   An option whose form leaves no room beside it"
        ),
        "{wide}"
    );

    let narrow = WRAPPED.help_text_at(30);
    assert!(
        narrow.contains("  -k FIELD, --key FIELD\n    The field to sort by"),
        "{narrow}"
    );
    assert!(narrow.contains("\n    An option whose form\n"), "{narrow}");
}

/// What `--help` prints to something other than a terminal is the plain
/// document's help, which is the rendering at `DEFAULT_HELP_WIDTH`.
#[test]
fn help_for_stdout_is_the_plain_document_away_from_a_terminal() {
    assert!(!crate::is_stdout_a_tty());
    assert_eq!(WRAPPED.help_text_for_stdout(), WRAPPED.help_text());
    assert_eq!(
        WRAPPED.help_text_for_stdout(),
        WRAPPED.help_text_at(DEFAULT_HELP_WIDTH)
    );
}
