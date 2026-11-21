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
    // A function shadowing a producer emits what it emits, unchecked.
    a_function_shadowing_a_producer_is_not_checked: Case::native(
        "fn ls { echo x }; ls | map nonsense | @json",
        "{\"nonsense\":null}\n",
        0,
    );
}
