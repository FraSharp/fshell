// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Native bindings observed through the shell: declarations and updates,
//! declared types, interpolation, member access, `unset`, `export`,
//! `source`, the shell's own special variables and `trap`.
//!
//! No reference shell models these, so every expectation is literal.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // Deep nesting evaluates, and text is counted in characters.
    deeply_nested_expressions_evaluate: Case::native(
        "let v = ((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((((42)))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))))); echo $v",
        "42\n",
        0,
    );
    deeply_nested_blocks_evaluate: Case::native(
        "let r = 0\nif $r == 0 {\n r = (0 + 1)\nif $r == 1 {\n r = (1 + 1)\nif $r == 2 {\n r = (2 + 1)\nif $r == 3 {\n r = (3 + 1)\nif $r == 4 {\n r = (4 + 1)\nif $r == 5 {\n r = (5 + 1)\nif $r == 6 {\n r = (6 + 1)\nif $r == 7 {\n r = (7 + 1)\nif $r == 8 {\n r = (8 + 1)\nif $r == 9 {\n r = (9 + 1)\nif $r == 10 {\n r = (10 + 1)\nif $r == 11 {\n r = (11 + 1)\nif $r == 12 {\n r = (12 + 1)\nif $r == 13 {\n r = (13 + 1)\nif $r == 14 {\n r = (14 + 1)\nif $r == 15 {\n r = (15 + 1)\nif $r == 16 {\n r = (16 + 1)\nif $r == 17 {\n r = (17 + 1)\nif $r == 18 {\n r = (18 + 1)\nif $r == 19 {\n r = (19 + 1)\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\n}\necho $r",
        "20\n",
        0,
    );
    text_is_counted_in_characters: Case::native(
        "let e = \"🦀🚀✨🎉\"; let j = \"こんにちは世界\"; string length $e $j; echo ($e + \" \" + $j)",
        "4\n7\n🦀🚀✨🎉 こんにちは世界\n",
        0,
    );
    // `read` takes its line from the pipeline feeding it and splits it at
    // `$IFS`, the last name keeping the rest; it outputs nothing.
    read_assigns_fields_from_the_pipeline: Case::native(
        "echo 'a b c' | read x rest; echo \"$x|$rest\"",
        "a|b c\n",
        0,
    );
    read_raw_keeps_backslashes: Case::native(
        "echo 'a\\ b' | read -r v; echo $v",
        "a\\ b\n",
        0,
    );
    // A fractional timeout that passes with no line is a false status, and
    // the names are still assigned, empty.
    read_times_out_with_a_false_status: Case::native(
        "sleep 1 | read -t 0.2 v; echo \"status $? [$v]\"",
        "status 1 []\n",
        0,
    );
    read_rejects_a_negative_timeout: Case::native("echo x | read -t -1 v", "", 2)
        .expect_diagnostic();
    // Every compound operator updates the binding in place, and a later
    // expression statement prints the value it computes.
    compound_assignments_update_the_binding: Case::native(
        "let a = 10; a = 5; a += 3; echo $a; a -= 2; echo $a; a *= 3; echo $a; a /= 2; echo $a; a + 1",
        "8\n6\n18\n9\n10\n",
        0,
    );
    negation_is_a_boolean_value: Case::native(
        "let n = !true; let m = !!true; echo $n $m",
        "false true\n",
        0,
    );
    // A declared type checks the bound value: primitive, or structural with
    // `..` admitting extra fields.
    declared_types_admit_matching_values: Case::native(
        "let port: Int = 8080\n\
         let cfg: { host: String, port: Int, .. } = {\"host\": \"localhost\", \"port\": 80, \"extra\": true}\n\
         echo \"port {port} cfg {cfg.port}\"",
        "port 8080 cfg 80\n",
        0,
    );
    primitive_declared_type_rejects_another_type: Case::native(
        "let port: Int = \"nope\"; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    structural_declared_type_rejects_a_missing_field: Case::native(
        "let cfg: { host: String, port: Int, .. } = {\"host\": \"localhost\"}; echo after",
        "",
        1,
    )
    .expect_diagnostic();
    // Interpolation accepts a name, a `$name` and an expression, and renders
    // values in their display form, never a debug form.
    interpolation_renders_names_and_expressions: Case::native(
        "let name = \"World\"; let n = 42; echo \"Hello, {$name} {name} {n} {n + 1}\"",
        "Hello, World World 42 43\n",
        0,
    );
    member_access_reads_nested_fields: Case::native(
        "let d = {meta: {name: \"nested\"}, name: \"top\"}; echo $d.name $d.meta.name",
        "top nested\n",
        0,
    );
    member_access_reads_integers_and_lists_from_a_nested_record: Case::native(
        "let user = {name: \"Ferris\", metadata: {role: \"admin\", level: 42}, tags: [\"rust\", \"shell\"]}\n\
         let level = $user.metadata.level; let tags = $user.tags; echo $level $tags",
        "42 [rust, shell]\n",
        0,
    );
    // A binding never shadows the command of the same name.
    a_binding_does_not_shadow_a_command: Case::native(
        "let emit = 3; emit --stdout ran; echo $emit",
        "ran\n3\n",
        0,
    );
    unset_removes_the_binding: Case::native(
        "let t = \"v\"; unset t; try { echo $t } catch |e| { echo unbound }",
        "unbound\n",
        0,
    );
    export_publishes_to_the_env_map_and_children: Case::native(
        "export FOO=bar; echo $env.FOO; printenv FOO",
        "bar\nbar\n",
        0,
    );
    // `source` runs the file in the caller's scope; its operand is a command
    // word, so a bare dotted file name is a path.
    source_binds_in_the_callers_scope: Case::native(
        "source lib.fsh; echo $sourced; let p = \"lib.fsh\"; source $p; echo $sourced",
        "99\n99\n",
        0,
    )
    .tree(&[("lib.fsh", "let sourced = 99\n")]);
    // `$'…'` expands C escapes, unlike double quotes.
    ansi_c_quoting_expands_escapes: Case::native(
        "argvdump $'\\x48\\x65\\x6c\\x6c\\x6f' $'a\\tb'",
        "argc=2\narg[0]=\"Hello\"\narg[1]=\"a\\tb\"\n",
        0,
    );
    // The arithmetic opener is `$((`, so a parenthesised first operand
    // nests rather than starting a command substitution.
    arithmetic_admits_a_parenthesised_first_operand: Case::native(
        "let n = $(((2 + 3) * 4)); echo $n",
        "20\n",
        0,
    );
    // `$status` is the native spelling of `$?`.
    status_spells_the_last_exit_status: Case::native(
        "sh -c 'exit 42'; echo $? $status; true; echo $? $status",
        "42 42\n0 0\n",
        0,
    );
    special_variables_describe_the_running_shell: Case::native(
        "let r = $RANDOM\n\
         if $r >= 0 && $r <= 32767 { echo random }\n\
         if $FSHPID == $$ { echo pid }\n\
         if $OSTYPE == \"macos\" || $OSTYPE == \"linux\" { echo ostype }",
        "random\npid\nostype\n",
        0,
    );
    // Capability modules are values in every invocation mode.
    capability_modules_are_values: Case::native(
        "let n = net.all; let p = process.spawn; echo $n $p",
        "Capability(NetworkAll) Capability(ProcessSpawn)\n",
        0,
    );
    // Native traps run fsh code: once the statement a signal arrived during
    // ends, and on `EXIT` when the shell leaves.
    native_trap_runs_its_action_and_continues: Case::native(
        "trap 'echo caught' USR1; kill -USR1 $$; echo after",
        "caught\nafter\n",
        0,
    );
    native_trap_runs_inside_a_loop: Case::native(
        "trap 'echo caught' USR1; for i in [1, 2] { kill -USR1 $$; echo \"i{i}\" }",
        "caught\ni1\ncaught\ni2\n",
        0,
    );
    native_exit_trap_runs_when_the_shell_leaves: Case::native(
        "trap 'echo bye' EXIT; echo hi; exit 4",
        "hi\nbye\n",
        4,
    );
    native_trap_that_exits_sets_the_status: Case::native(
        "trap 'echo bye; exit 5' EXIT; echo hi",
        "hi\nbye\n",
        5,
    );
    // `trap` with no operands lists the recorded actions; `-` removes one.
    trap_lists_and_removes_recorded_actions: Case::native(
        "trap \"echo hi\" INT; trap; trap - INT; trap; echo done",
        "trap -- 'echo hi' INT\ndone\n",
        0,
    );
    // An `EXIT` action runs when the shell leaves, in either engine.
    trap_exit_action_runs_when_the_script_ends:
        Case::posix("trap 'echo bye' EXIT; echo body")
            .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    // --- options that change how a script runs ------------------------------
    // An unset variable is an error unless `nounset` is off, when it reads as
    // null.
    an_unset_variable_is_an_error_by_default:
        Case::native("echo $nonexistent_var; echo after", "", 1).expect_diagnostic();
    unsetopt_nounset_reads_an_unset_variable_as_null: Case::native(
        "unsetopt nounset; let check = $nonexistent_var; echo \"[{check}]\"",
        "[]\n",
        0,
    );
    // `noexec` parses a script without running it; the option itself still
    // applies to the scripts started after it is set.
    noexec_parses_a_sourced_file_without_running_it: Case::native(
        "echo 'echo ran' > s.fsh; setopt noexec; source s.fsh; unsetopt noexec; \
         echo checked; source s.fsh",
        "checked\nran\n",
        0,
    );
    // `cd` takes a variable's value as the directory only when `cdable_vars`
    // is on, and `autopushd` records the directory it leaves in `$DIRSTACK`.
    cdable_vars_is_off_by_default: Case::native(
        "let hop = \"tgt\"; cd hop; cat marker",
        "",
        1,
    )
    .tree(&[("tgt/marker", "found\n")])
    .expect_diagnostic();
    cdable_vars_lets_cd_name_a_variable: Case::native(
        "let hop = \"tgt\"; setopt cdable_vars; cd hop; cat marker",
        "found\n",
        0,
    )
    .tree(&[("tgt/marker", "found\n")]);
    autopushd_records_each_directory_cd_leaves: Case::native(
        "setopt autopushd; cd tgt; cd ..; $DIRSTACK | count",
        "2\n",
        0,
    )
    .tree(&[("tgt/marker", "found\n")]);
    // Integers divide to an integer and floats keep their fraction; a value
    // whose fraction is zero prints without it.
    arithmetic_on_integers_and_floats: Case::native(
        "5 + 3; 6 * 7; 10 / 3; 1.5 + 2.5; 1.5 * 2; 7.0 / 2",
        "8\n42\n3\n4\n3\n3.5\n",
        0,
    );
    // A list statement prints one item per line; a map prints as one record.
    list_and_map_literals_print_as_values: Case::native(
        "[1, 2, 3]; {name: \"Alice\", age: 30}",
        "1\n2\n3\n{\"name\":\"Alice\",\"age\":30}\n",
        0,
    );
    // `<<EOF` binds the body, trailing line break included.
    a_heredoc_binds_its_body: Case::native(
        "let data = <<EOF\nhello world\nEOF\necho \"[$data]\"",
        "[hello world\n]\n",
        0,
    );
    export_accepts_every_spelling_of_a_binding: Case::native(
        "export A=\"hello world\"; export B=foobar; export C = \"spaced\"; \
         echo $A $B $C; sh -c 'echo \"$A|$B|$C\"'",
        "hello world foobar spaced\nhello world|foobar|spaced\n",
        0,
    );
    // A background statement runs in a child, so its binding never reaches
    // the shell that started it.
    a_background_binding_does_not_reach_the_shell: Case::native(
        "let x = 1\nlet x = 2 &\nwait\necho $x",
        "1\n",
        0,
    );
    // `~` is the home directory at the start of a word, and only there.
    tilde_expands_at_the_start_of_a_command_argument: Case::native(
        "echo ~/projects; echo ~; echo \"~\"; let r = $| echo ~/p |; echo $r | count",
        "{HOME}/projects\n{HOME}\n~\n1\n",
        0,
    );
    // A process substitution is the path of a file holding the output.
    input_process_substitution_is_a_file_of_the_output: Case::native(
        "let p = <(echo hello); echo $p | count; cat $p",
        "1\nhello\n",
        0,
    );
}
