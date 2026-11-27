// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! A pipeline names only fields its records can carry. A stage naming a field
//! that none of the records reaching it holds is an error before any stage
//! runs, instead of a `sort` that orders nothing, a `map` column of nulls or a
//! `filter` that drops every record. No reference shell has typed records, so
//! every expectation here is literal.

use fshell_specifications::compatibility::Case;
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // The statement fails as a whole; the statements after it do not run.
    a_misspelt_field_stops_the_statement: Case::native(
        "echo before; ls d | map name sise; echo after",
        "before\n",
        1,
    )
    .tree(&[("d/a.txt", "a\n")])
    .expect_diagnostic();
    // An unquoted word in a condition names a field; one no record carries
    // would drop every record.
    an_unquoted_word_in_a_filter_is_rejected: Case::native(
        "ls d | filter type == file | count",
        "",
        1,
    )
    .tree(&[("d/a.txt", "a\n")])
    .expect_diagnostic();
    a_quoted_word_in_a_filter_is_text: Case::native(
        "ls d | filter type == \"file\" | map name | @json",
        "{\"name\":\"a.txt\"}\n",
        0,
    )
    .tree(&[("d/a.txt", "a\n")]);
    // A record that lacks the field a condition names is dropped, not an
    // error, while another record carries it.
    a_record_without_the_field_does_not_match: Case::native(
        "let users = [{\"name\": \"Alice\", \"score\": 90}, {\"name\": \"Bob\"}, \
         {\"name\": \"Charlie\", \"score\": 40}]; $users | filter score > 50 | @json",
        "{\"name\":\"Alice\",\"score\":90}\n",
        0,
    );
    // `map` decides the fields every later stage sees.
    a_field_projected_away_is_rejected_downstream: Case::native(
        "ls d | map name | sort size",
        "",
        1,
    )
    .tree(&[("d/a.txt", "a\n")])
    .expect_diagnostic();
    a_variable_named_in_a_filter_is_not_a_field: Case::native(
        "let kind = \"file\"; ls d | filter type == kind | count",
        "1\n",
        0,
    )
    .tree(&[("d/a.txt", "a\n")]);
    // A function shadowing a producer emits what it emits, unchecked, so the
    // field is not known before the line runs; a line that is not a record is
    // refused rather than turned into a column of nulls.
    a_function_shadowing_a_producer_is_not_checked: Case::native(
        "fn ls { echo x }; ls | map nonsense | @json",
        "",
        0,
    )
    .expect_diagnostic();
    // A list of records is a stream; `sort`, `filter` and `map` take their
    // fields by name.
    records_sort_filter_and_project_by_field: Case::native(
        "let files = [{name: \"c.txt\", size: 100}, {name: \"a.txt\", size: 10}, {name: \"b.txt\", size: 50}]; \
         $files | sort size | map name | @json; $files | filter size >= 50 | count; \
         $files | map name | @json",
        "{\"name\":\"a.txt\"}\n{\"name\":\"b.txt\"}\n{\"name\":\"c.txt\"}\n2\n\
         {\"name\":\"c.txt\"}\n{\"name\":\"a.txt\"}\n{\"name\":\"b.txt\"}\n",
        0,
    );
    // A record without the field a sort names cannot be placed in the order,
    // so the stage refuses it instead of sorting it as if the field were null.
    sort_refuses_a_record_without_the_named_field: Case::native(
        "let r = [{a: 1}, {b: 2}]; $r | sort a",
        "",
        1,
    )
    .expect_diagnostic();
    // The builtin's `-k` names the same field and refuses the same record.
    sort_key_refuses_a_record_without_the_named_field: Case::native(
        "let r = [{a: 1}, {b: 2}]; $r | sort -k a",
        "",
        1,
    )
    .expect_diagnostic();
    // A field that is present with the value null is a value like any other:
    // null sorts before every other value.
    sort_orders_a_present_null_field_first: Case::native(
        "let r = [{a: 2}, {a: null}, {a: 1}]; $r | sort a | @json",
        "{\"a\":null}\n{\"a\":1}\n{\"a\":2}\n",
        0,
    );
    a_filter_then_a_descending_sort_orders_the_survivors: Case::native(
        "let files = [{name: \"small.log\", size: 10}, {name: \"medium.txt\", size: 500}, {name: \"large.bin\", size: 5000}]; \
         let big = $files | filter size > 100 | sort size desc; $big | map name size | @json",
        "{\"name\":\"large.bin\",\"size\":5000}\n{\"name\":\"medium.txt\",\"size\":500}\n",
        0,
    );
    // A utility's lines feed a typed stage.
    an_external_commands_lines_are_counted: Case::native("seq 5 | count", "5\n", 0);
}
