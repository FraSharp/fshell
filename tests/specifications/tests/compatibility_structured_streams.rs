// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Where text becomes typed data: process output, documents and files read
//! by builtins, decoded at the boundary into the records a native stage sees.
//!
//! A process writes a document line by line, so a boundary decoder must frame
//! the whole document before parsing it; a record stream must reach a typed
//! stage as records whoever produced the bytes. No reference shell models
//! typed values, so every expectation here is literal.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

/// A `ps aux` table as macOS prints it, with the columns the bridge reads.
const PS_MACOS: &[(&str, &str)] = &[(
    "ps",
    "#!/bin/sh\n\
     echo 'USER PID %CPU %MEM VSZ RSS TT STAT STARTED TIME COMMAND'\n\
     echo 'root 4242 25.5 1.2 102400 5120 ttys000 S 1:00PM 0:01.23 worker --two words'\n\
     echo 'alice 4243 9.0 0.1 51200 1024 ttys001 S 1:00PM 0:00.01 idle'\n\
     echo 'bob 4244 0.0 0.0 0 - ttys002 Z 1:00PM 0:00.00 zombie'\n",
)];

/// The same table with Linux's header (`TTY`, `START`).
const PS_LINUX: &[(&str, &str)] = &[(
    "ps",
    "#!/bin/sh\n\
     echo 'USER PID %CPU %MEM VSZ RSS TTY STAT START TIME COMMAND'\n\
     echo 'root 4242 25.5 1.2 102400 5120 pts/0 S 13:00 0:01.23 worker --two words'\n\
     echo 'alice 4243 0.0 0.1 51200 1024 pts/1 S 13:00 0:00.01 idle'\n",
)];

compatibility_cases! {
    // `string` takes its operation's operand first and the strings after
    // it, emitting one result per string; without strings, each record or
    // line of the input is one.
    string_operates_on_each_string_operand: Case::native(
        "string upper hello world; string length héllo ab; string contains wor 'hello world' 'bye'",
        "HELLO\nWORLD\n5\n2\ntrue\nfalse\n",
        0,
    );
    string_split_takes_the_separator_first: Case::native(
        "string split , 'a,b' | @json; echo 'x:y:z' | string split : | @json",
        "[\"a\",\"b\"]\n[\"x\",\"y\",\"z\"]\n",
        0,
    );
    string_reads_an_external_commands_lines: Case::native(
        "printf ' a \\n b' | string trim; printf 'ab\\ncd\\n' | string starts-with c",
        "a\nb\nfalse\ntrue\n",
        0,
    );
    // `sub` counts from 1, or from -1 at the end, as fish does.
    string_sub_counts_characters_from_either_end: Case::native(
        "string sub -s 2 -l 3 abcdef; string sub --start -2 abcdef; string substring -l 2 héllo",
        "bcd\nef\nhé\n",
        0,
    );
    string_takes_each_element_of_a_list_as_a_string: Case::native(
        "let words = [\"ab\", \"cde\"]; string length $words; let t = (string trim ' x '); string upper $t",
        "2\n3\nX\n",
        0,
    );
    string_sub_refuses_a_zero_start: Case::native("string sub -s 0 abc", "", 2).expect_diagnostic();
    string_needs_an_operation: Case::native("string", "", 2).expect_diagnostic();
    // A pretty-printed document spans process lines; `@json` buffers it into
    // one document instead of failing on its first line.
    json_document_spanning_process_lines_decodes_as_one_value: Case::native(
        "cat data.json | @json | map name stars | @json",
        "{\"name\":\"fshell\",\"stars\":231}\n",
        0,
    )
    .tree(&[("data.json", "{\n  \"name\": \"fshell\",\n  \"stars\": 231\n}\n")]);
    // A CSV document is one stream: its header is read once, whether the
    // lines arrive as records from `cat` or as bytes from a utility.
    csv_reads_one_document_across_the_stream: Case::native(
        "cat people.csv | csv | map n | @json; /bin/cat people.csv | csv | map age | @json",
        "{\"n\":\"x\"}\n{\"n\":\"y\"}\n{\"age\":40}\n{\"age\":7}\n",
        0,
    )
    .tree(&[("people.csv", "n,age\nx,40\ny,7\n")]);
    // A quoted field keeps its commas and line breaks, from a file read by
    // `cat` and from a utility's bytes alike.
    csv_keeps_quoted_fields_whole: Case::native(
        "cat q.csv | csv | map who | @json; /bin/cat q.csv | csv | map note | @json",
        "{\"who\":\"ada, lovelace\"}\n{\"note\":\"line one\\nline two\"}\n",
        0,
    )
    .tree(&[("q.csv", "who,note\n\"ada, lovelace\",\"line one\nline two\"\n")]);
    // A top-level array is a sequence of values, one pipeline item each.
    json_array_spreads_one_item_per_element: Case::native(
        "echo '[{\"n\": 1}, {\"n\": 2}, {\"n\": 3}]' | @json | filter n > 1 | count",
        "2\n",
        0,
    );
    // The header row names the columns; numeric cells become numbers.
    csv_document_spanning_process_lines_decodes_into_typed_records: Case::native(
        "cat data.csv | @csv | @json",
        "{\"age\":36,\"name\":\"ada\"}\n{\"age\":24,\"name\":\"bob\"}\n",
        0,
    )
    .tree(&[("data.csv", "name,age\nada,36\nbob,24\n")]);
    yaml_document_spanning_process_lines_decodes_as_one_value: Case::native(
        "cat doc.yaml | @yaml | @json",
        "{\"age\":36,\"name\":\"ada\"}\n",
        0,
    )
    .tree(&[("doc.yaml", "name: ada\nage: 36\n")]);
    // `---` separates documents within one stream.
    yaml_stream_decodes_one_value_per_document: Case::native(
        "cat multi.yaml | @yaml | @json",
        "{\"name\":\"a\"}\n{\"name\":\"b\"}\n",
        0,
    )
    .tree(&[("multi.yaml", "name: a\n---\nname: b\n")]);
    // NDJSON from a process reaches a typed stage as records: `map` projects
    // a field of each line rather than seeing text.
    external_json_lines_reach_a_typed_stage_as_records: Case::native(
        "emit --stdout '{\"id\": 42, \"status\": \"Running\"}' | map id",
        "{\"id\":42}\n",
        0,
    );
    // Who wrote the bytes must not decide their type: the same line from the
    // `printf` builtin is the same record.
    builtin_json_lines_reach_a_typed_stage_as_records: Case::native(
        "printf '%s\\n' '{\"id\": 42, \"status\": \"Running\"}' | map id",
        "{\"id\":42}\n",
        0,
    );
    // Who ran `cat` does not change what its bytes mean: the builtin frames a
    // file exactly as the utility does, so the same line is the same record.
    builtin_cat_frames_a_file_as_the_utility_does: Case::native(
        "cat one.json | map id",
        "{\"id\":7}\n",
        0,
    )
    .tree(&[("one.json", "{\"id\": 7}\n")]);
    utility_cat_frames_a_file_as_the_builtin_does: Case::native(
        "/bin/cat one.json | map id",
        "{\"id\":7}\n",
        0,
    )
    .tree(&[("one.json", "{\"id\": 7}\n")]);
    // A line is not a record: `map` names fields, so it says so instead of
    // filling a column with null.
    a_text_line_reaching_map_is_refused: Case::native(
        "cat notes.txt | map id",
        "",
        1,
    )
    .tree(&[("notes.txt", "plain text\n")])
    .expect_diagnostic();
    // An alias expands into stages of its own and converts nothing at its
    // edge, so an unterminated line stays unterminated through it.
    an_alias_stage_keeps_bytes_unconverted: Case::native(
        "alias c='cat'; sh -c 'printf x' | c | cat",
        "x",
        0,
    )
    .engines(&[Engine::Native]);
    // A builtin that hands the call to its utility passes the bytes it was
    // given, not a re-encoding of them: CRLF stays CRLF.
    a_declined_builtin_passes_the_bytes_to_its_utility: Case::posix(
        "printf '2\\r\\n1\\r\\n' | sort -n",
    )
    .engines(&[Engine::Native, Engine::Posix]);
    // A line that is not UTF-8 keeps its terminator through a records stage,
    // so the bytes the next stage reads are the bytes that were written.
    non_utf8_line_keeps_its_terminator_through_a_records_stage: Case::posix(
        r##"sh -c 'printf "a\377b\n"' | sort | od -An -tx1"##,
    )
    .engines(&[Engine::Native, Engine::Posix]);
    // A table's numeric columns are numbers, so a filter compares them and a
    // field keeps the type its header names.
    ps_macos_cpu_is_a_number: Case::native(
        "ps aux | filter cpu > 10.0 | map pid | @json",
        "{\"pid\":4242}\n",
        0,
    )
    .stubs(PS_MACOS);
    ps_linux_cpu_is_a_number: Case::native(
        "ps aux | filter cpu > 10.0 | map pid | @json",
        "{\"pid\":4242}\n",
        0,
    )
    .stubs(PS_LINUX);
    ps_pid_is_a_number: Case::native(
        "ps aux | filter pid == 4243 | map user | @json",
        "{\"user\":\"alice\"}\n",
        0,
    )
    .stubs(PS_MACOS);
    // Sorting by a numeric column orders numbers, not their text: 25.5 is
    // the largest, though "9.0" sorts after it lexicographically.
    ps_sort_by_a_numeric_column_orders_numbers: Case::native(
        "ps aux | sort -r -k cpu | limit 1 | map pid | @json",
        "{\"pid\":4242}\n",
        0,
    )
    .stubs(PS_MACOS);
    // A cell that is not a plain number keeps its text.
    ps_unparseable_cell_stays_text: Case::native(
        "ps aux | filter pid == 4244 | map rss | @json",
        "{\"rss\":\"-\"}\n",
        0,
    )
    .stubs(PS_MACOS);
    // The last column is the command, spaces included.
    ps_command_keeps_its_spaces: Case::native(
        "ps aux | filter pid == 4242 | map command | @json",
        "{\"command\":\"worker --two words\"}\n",
        0,
    )
    .stubs(PS_MACOS);
    // A stage that names a field needs records: a text line has none.
    sort_naming_a_field_on_a_text_line_is_refused: Case::native(
        "cat notes.txt | sort size",
        "",
        1,
    )
    .tree(&[("notes.txt", "plain text\n")])
    .expect_diagnostic();
    // A record has fields, and sorting records without one is not a sort.
    sort_records_without_a_field_is_refused: Case::native(
        "cat one.json | sort",
        "",
        2,
    )
    .tree(&[("one.json", "{\"id\": 7}\n")])
    .expect_diagnostic();
    // A field position is the utility's grammar, not the name of a record
    // field, so `sort -k 2` must reach the `sort` on PATH.
    sort_positional_key_is_the_utilitys: Case::posix("printf '%s\\n' 'b 2' 'a 1' | sort -k 2")
        .engines(&[Engine::Native, Engine::Posix]);
    // With a field named, the same bytes sort as records.
    cat_sorts_json_lines_by_a_field: Case::native(
        "cat two.ndjson | sort -k id | map id",
        "{\"id\":1}\n{\"id\":2}\n",
        0,
    )
    .tree(&[("two.ndjson", "{\"id\":2}\n{\"id\":1}\n")]);
    // `grep` over a list of strings keeps the matching items, and `@text`
    // writes each item of a list as one line.
    grep_keeps_the_matching_items_of_a_list: Case::native(
        "let fruits = [\"apple\", \"banana\", \"pineapple\", \"cherry\"]; $fruits | grep \"apple\"",
        "apple\npineapple\n",
        0,
    );
    text_boundary_writes_each_list_item_as_a_line: Case::native(
        "let items = [10, 20, 30]; $items | @text",
        "10\n20\n30\n",
        0,
    );
    // A file search reports each matching line as a typed record.
    grep_file_search_emits_one_record_per_matching_line: Case::native(
        "grep -n needle haystack.txt | @json",
        "{\"file\":\"haystack.txt\",\"line\":1,\"matched\":true,\"offset\":0,\"text\":\"a needle\"}\n\
         {\"file\":\"haystack.txt\",\"line\":3,\"matched\":true,\"offset\":11,\"text\":\"needle c\"}\n",
        0,
    )
    .tree(&[("haystack.txt", "a needle\nb\nneedle c\n")]);
    // `help group-by` documents an aggregation builtin that is not registered.
    group_by_aggregates_records_by_a_key: Case::native(
        "let items = [{id: 1, category: \"A\"}, {id: 2, category: \"B\"}, {id: 3, category: \"A\"}]; \
         $items | group-by category | @json",
        "{\"A\":[{\"category\":\"A\",\"id\":1},{\"category\":\"A\",\"id\":3}],\"B\":[{\"category\":\"B\",\"id\":2}]}\n",
        0,
    )
    .known_failure(
        "group-by-not-registered",
        "`help group-by` documents the builtin, but no handler is registered, \
         so the name is an unknown command",
        &[Engine::Native],
    );
    // `help join` documents an inner join of two record lists on a key.
    join_merges_records_that_share_a_key: Case::native(
        "let people = [{id: 1, name: \"Alice\"}, {id: 2, name: \"Bob\"}]; \
         let roles = [{id: 1, role: \"Admin\"}, {id: 3, role: \"User\"}]; \
         $people | join $roles id | @json",
        "{\"id\":1,\"name\":\"Alice\",\"role\":\"Admin\"}\n",
        0,
    )
    .known_failure(
        "join-not-registered",
        "`help join` documents the builtin, but no handler is registered, so \
         `join` resolves to the external join(1) utility",
        &[Engine::Native],
    );
    // `json` takes a path: `.name` selects a field, `[n]` an element and
    // `[]` every element; a path that names nothing selects null.
    json_query_selects_fields_and_iterates_arrays: Case::native(
        r##"let payload = '{"users":[{"name":"ada","age":36},{"name":"bob","age":24}]}'; $payload | json .users[1].name; $payload | json .users[].name"##,
        "bob\nada\nbob\n",
        0,
    );
    json_query_of_a_missing_path_is_null: Case::native(
        r##"let payload = '{"a":1}'; $payload | json .missing | @json"##,
        "null\n",
        0,
    );
    // A builtin's error is that command failing, with the usage status.
    json_query_with_an_invalid_index_is_a_usage_error: Case::native(
        "let payload = '{}'; $payload | json '[x]'; echo status=$?",
        "status=2\n",
        0,
    )
    .expect_diagnostic();
    // A pretty-printed document held in one string is one value.
    json_document_in_one_string_decodes_as_one_value: Case::native(
        r##"let doc = $'{\n  "name": "test",\n  "value": 42\n}'; $doc | @json | map name value | @json; $doc | @json | count"##,
        "{\"name\":\"test\",\"value\":42}\n1\n",
        0,
    );
    // One document per line streams as one item per line.
    json_lines_in_one_string_stream_independently: Case::native(
        r##"let lines = $'{"a": 1}\n{"a": 2}'; $lines | @json | count; $lines | @json | map a | @json"##,
        "2\n{\"a\":1}\n{\"a\":2}\n",
        0,
    );
    // An object that happens to have `type` and `value` keys is data, not a
    // hidden encoding of an internal value.
    json_object_with_type_and_value_keys_is_plain_data: Case::native(
        r##"let doc = '{"type":"Map","value":[["a",1]]}'; $doc | @json | map type | @json; $doc | @json | @json"##,
        "{\"type\":\"Map\"}\n{\"type\":\"Map\",\"value\":[[\"a\",1]]}\n",
        0,
    );
    // Text that is not a document is a failure, and the script stops.
    json_decoding_text_that_is_not_json_stops_the_script: Case::native(
        "let bad = 'not valid json'; $bad | @json; echo unreachable",
        "",
        1,
    )
    .expect_diagnostic();
    // A string bound to a name is a stream of one for the stage after it.
    string_operates_on_a_bound_text: Case::native(
        "let text = \"hello\"; $text | string upper; let t = \"  hi  \"; $t | string trim; \
         let h = \"hello world\"; $h | string contains world; $h | string lower",
        "HELLO\nhi\ntrue\nhello world\n",
        0,
    );
    // A parenthesised command is the list of results it produced, so each
    // step of a chain takes the whole list as its input.
    string_steps_chain_through_parenthesised_results: Case::native(
        "let raw = \"  frontend, backend, database  \"; let trimmed = (string trim $raw); \
         let upper = (string upper $trimmed); let parts = (string split \", \" $upper); \
         echo $trimmed; echo $upper; $parts | @json",
        "[frontend, backend, database]\n[FRONTEND, BACKEND, DATABASE]\n[\"FRONTEND\",\"BACKEND\",\"DATABASE\"]\n",
        0,
    );
}
