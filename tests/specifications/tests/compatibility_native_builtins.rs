// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native builtins observed through the shell: what `echo`, `printf`,
//! `test`, `type`, `which`, `alias`, the file builtins, `set` and `select`
//! print, assign and report, and how the shell's options change which
//! command a name runs.
//!
//! No reference shell models the native builtins' typed results, so every
//! expectation is literal.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // `unsafe` opens a block only before `{`; before anything else it is the
    // command that runs another without kernel confinement.
    unsafe_runs_a_command: Case::native(
        "unsafe sh -c 'echo ran'; unsafe { echo block }",
        "ran\nblock\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    // The words after `echo` are one line joined by single spaces; `-n`
    // drops the line break and `-e` reads escapes.
    echo_joins_its_arguments_into_one_line: Case::native(
        "echo hello world; echo \"hello   world\"; echo -n a; echo b; echo -e \"c\\td\"",
        "hello world\nhello   world\nab\nc\td\n",
        0,
    );
    // A `-` after a command word is an argument, never a subtraction.
    a_standalone_dash_is_an_argument_not_a_subtraction: Case::native(
        "echo - x",
        "- x\n",
        0,
    );
    a_standalone_dash_before_a_heredoc_names_standard_input: Case::native(
        "cat - <<'EOF'\ndash-heredoc-ok\nEOF\n",
        "dash-heredoc-ok\n",
        0,
    );
    printf_formats_its_arguments: Case::native(
        "printf \"Hello %s!\\n\" World; printf \"hello %s %d\\n\" world 42",
        "Hello World!\nhello world 42\n",
        0,
    );
    // `test` and `[` report through the status; a substitution of a builtin
    // is the one value it produced.
    test_and_brackets_report_their_result_as_a_status: Case::native(
        "test -n \"\"; echo $?; test -z \"\"; echo $?; [ \"a\" = \"a\" ]; echo $?; \
         [ \"a\" != \"b\" ]; echo $?; test 3 -gt 1; echo $?",
        "1\n0\n0\n0\n0\n",
        0,
    );
    a_substitution_of_a_builtin_is_its_one_value: Case::native(
        "let t1 = $(test -n \"\"); let t2 = $(test -z \"\"); let t = $(true); let f = $(false); \
         let p = $(printf \"hello %s %d\" world 42); echo $t1 $t2 $t $f \"[$p]\"",
        "false true true false [hello world 42]\n",
        0,
    );
    sleep_takes_a_duration_with_a_unit: Case::native("sleep 5ms; sleep 0.01; echo done", "done\n", 0);
    true_and_false_set_the_status: Case::native(
        "true; echo $?; false; echo $?; true && echo and; false || echo or",
        "0\n1\nand\nor\n",
        0,
    );
    // `set` flips the options `$options` reports and fills the positional
    // parameters; neither makes a later failing command fatal on its own.
    set_flags_and_positional_parameters: Case::native(
        "set -e; echo $options.errexit; set +e; echo $options.errexit; \
         set -o pipefail; echo $options.pipefail; set +o pipefail; echo $options.pipefail; \
         set -- foo bar baz; echo $1 $2 $3 $#; false; echo after",
        "true\nfalse\ntrue\nfalse\nfoo bar baz 3\nafter\n",
        0,
    );
    // `type` is a record for a builtin and for a program found on `PATH`.
    type_reports_a_builtin_as_a_record: Case::native(
        "type echo",
        "{\"name\":\"echo\",\"type\":\"builtin\"}\n",
        0,
    );
    which_prints_the_path_of_a_program: Case::native(
        "which fshell-stub | string ends-with /fshell-stub",
        "true\n",
        0,
    )
    .stubs(&[("fshell-stub", "#!/bin/sh\n")]);
    which_reports_a_missing_program_as_a_failure: Case::native(
        "which fshell-missing; echo $?",
        "1\n",
        0,
    )
    .expect_diagnostic();
    // `alias name text` and `alias name = text` define; `alias name` prints
    // the definition as it was entered, and a missing one fails.
    alias_defines_queries_and_deletes: Case::native(
        "alias ll=\"echo a\"; alias gs echo b c; ll; gs; alias gs; alias --delete ll; alias ll; echo $?",
        "a\nb c\nalias gs = \"echo b c\"\n1\n",
        0,
    )
    .expect_diagnostic();
    alias_expands_to_its_command: Case::native("alias l \"echo listed\"; l", "listed\n", 0);
    // A quoted word is data: the expansion writes each argument as one literal
    // word, never as syntax the caller avoided.
    alias_argument_command_substitution_stays_text: Case::native(
        "alias x = echo PRE; x 'a$(echo SUB)'",
        "PRE a$(echo SUB)\n",
        0,
    );
    alias_argument_backticks_stay_text: Case::native(
        "alias x = echo PRE; x 'a`echo SUB`'",
        "PRE a`echo SUB`\n",
        0,
    );
    alias_argument_glob_stays_text: Case::native(
        "alias x = echo PRE; x '*'",
        "PRE *\n",
        0,
    );
    alias_argument_separator_stays_text: Case::native(
        "alias x = echo PRE; x 'a;echo'",
        "PRE a;echo\n",
        0,
    );
    alias_argument_with_a_space_stays_one_argument: Case::native(
        "alias x = printf %s\\n; x 'a b'",
        "a b\n",
        0,
    );
    alias_empty_argument_reaches_the_expansion: Case::native(
        "alias x = test -n; x ''",
        "",
        1,
    );
    alias_number_argument_reaches_the_expansion: Case::native(
        "alias x = echo PRE; let n = 42; x $n",
        "PRE 42\n",
        0,
    );
    // An alias used as a stage receives the stream before it, and the
    // capture of the pipeline holds what it produced.
    alias_as_a_pipeline_stage_receives_upstream_data: Case::native(
        "alias total count; echo one | total; let r = $| echo one | total |; echo $r | count",
        "1\n1\n",
        0,
    );
    // A function with a program's name runs that program with its arguments.
    a_function_wraps_a_command: Case::native(
        "fn show() { printf \"%s\\n\" a b }; show",
        "a\nb\n",
        0,
    );
    // A disabled builtin leaves its name to the program of that name.
    disabling_a_builtin_hands_its_name_to_the_program: Case::native(
        "type echo | map type; set disabled_builtins \"echo\"; type echo | map type",
        "{\"type\":\"builtin\"}\n{\"type\":\"external\"}\n",
        0,
    );
    // `command_binaries` maps a command name to the program it runs.
    a_command_binary_names_the_program_to_run: Case::native(
        "let binaries = {\"fshell-echo\": \"/bin/echo\"}; set command_binaries $binaries; \
         fshell-echo 'hello world'",
        "hello world\n",
        0,
    );
    touch_mkdir_and_rm_change_the_workspace: Case::native(
        "touch f.txt; test -f f.txt; echo $?; rm f.txt; test -e f.txt; echo $?; \
         mkdir newdir; test -d newdir; echo $?",
        "0\n1\n0\n",
        0,
    );
    // The text of a file reaches the terminal exactly as stored, and a
    // stage after it reads it as one item per line.
    cat_writes_a_file_exactly_and_streams_its_lines: Case::native(
        "printf 'hello\\nworld' > f.txt; cat f.txt; echo '|'; cat f.txt | count",
        "hello\nworld|\n2\n",
        0,
    );
    // Without a terminal there is nobody to choose, so the first item is
    // the selection, from arguments, a list and a multiple selection alike.
    select_without_a_terminal_takes_the_first_item: Case::native(
        "select foo bar baz; let items = [\"apple\", \"banana\"]; $items | select; $items | select -m",
        "foo\napple\napple\n",
        0,
    );
    // `pushd` emits the stack it leaves as one item.
    pushd_emits_the_stack_as_one_item: Case::native(
        "pushd dir | count",
        "1\n",
        0,
    );
}
