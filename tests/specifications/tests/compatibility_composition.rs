// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Pipelines, logical operators, subshells and exit-status propagation.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    semicolon_sequences: Case::posix_only("emit --stdout a; emit --stdout b");
    and_short_circuits: Case::posix_only("false && emit --stdout nope");
    // `set -e` is ignored for commands being tested, and that exemption
    // reaches inside them: a function that fails is an answer, not an exit.
    errexit_is_ignored_inside_a_tested_command:
        Case::posix("set -e; f() { false; }; f || emit --stdout caught; emit --stdout after")
            .expect_engine(Engine::Posix);
    // `set -u` fails an unset parameter. The reference shells disagree on the
    // status (bash 127 under `-c`, dash 2), so the expectation is literal:
    // the command does not run and the shell leaves with status 1.
    nounset_fails_an_unset_parameter: Case::native(
        "set -u; emit --stdout $UNSET_IN_THE_FIXTURE; emit --stdout after",
        "",
        1,
    )
    .engines(&[Engine::Posix, Engine::Native, Engine::Auto])
    .expect_engine(Engine::Posix)
    .expect_diagnostic();
    nounset_allows_the_empty_positional_list:
        Case::posix("set -u; for x in \"$@\"; do emit --stdout $x; done; emit --stdout done")
            .expect_engine(Engine::Posix);
    // A shell-level expansion failure in a stage reports once and leaves that
    // stage's status: the last stage still decides the pipeline, and
    // `pipefail` still asks for the rightmost failure. The wording is the
    // POSIX layer's own, so only its presence is stated here.
    expansion_failure_outside_a_pipeline_fails_the_run:
        Case::native("echo $((1/0))", "", 1)
            .engines(&[Engine::Posix, Engine::Auto])
            .expect_engine(Engine::Posix)
            .expect_diagnostic();
    expansion_failure_in_a_pipeline_leaves_its_stage_the_failure:
        Case::native(
            "echo $((1/0)) | emit --stdout reached",
            "reached\n",
            0,
        )
        .engines(&[Engine::Posix, Engine::Auto])
        .expect_engine(Engine::Posix)
        .expect_diagnostic();
    pipefail_takes_an_expansion_failure_in_a_stage:
        Case::native(
            "set -o pipefail; echo $((1/0)) | emit --stdout reached",
            "reached\n",
            1,
        )
        .engines(&[Engine::Posix, Engine::Auto])
        .expect_engine(Engine::Posix)
        .expect_diagnostic();
    // A trapped signal runs its action once the command it arrived during
    // ends, and the shell carries on; `$?` is what it was before the action.
    signal_trap_runs_when_the_shell_is_signalled:
        Case::posix_only("trap 'emit --stdout caught' USR1; kill -USR1 $$; emit --stdout after");
    signal_trap_runs_between_the_commands_of_a_loop: Case::posix_only(
        "trap 'emit --stdout caught' USR1; for i in 1 2; do kill -USR1 $$; emit --stdout $i; done"
    );
    signal_trap_keeps_the_status_before_it: Case::posix_only(
        "trap 'true' USR1; false; kill -USR1 $$ || emit --stdout kill-failed; emit --stdout \"rc=$?\""
    );
    signal_trap_that_exits_ends_the_shell: Case::posix_only(
        "trap 'emit --stdout caught; exit 3' TERM; kill -TERM $$; emit --stdout after"
    );
    // `''` ignores a signal; `-` puts back its default, which ends the shell.
    ignored_signal_is_survived: Case::posix_only("trap '' USR1; kill -USR1 $$; emit --stdout survived");
    reset_trap_restores_the_default_action: Case::posix_only(
        "trap 'emit --stdout caught' USR1; trap - USR1; kill -USR1 $$; emit --stdout after"
    );
    untrapped_user_signal_ends_the_shell:
        Case::posix_only("kill -USR1 $$; emit --stdout after");
    // A reader that stops early ends an endless writer, in either engine.
    an_early_reader_ends_an_endless_writer: Case::posix("yes data | head -n 3")
        .engines(&[Engine::Posix, Engine::Native, Engine::Auto]);
    // `limit` takes the first records that reach it, after a filter too.
    limit_takes_the_first_records_after_a_filter: Case::native(
        "let d = [{id: 1, on: true}, {id: 2, on: false}, {id: 3, on: true}, {id: 4, on: true}]; $d | filter on == true | limit 2 | map id | @json",
        "{\"id\":1}\n{\"id\":3}\n",
        0,
    );
    // `&` runs a list in the background and `$!` names its process.
    background_list_sets_its_process_id: Case::posix_only(
        "emit --stdout bg > /dev/null & case $! in ''|*[!0-9]*) emit --stdout bad ;; *) emit --stdout pid ;; esac; wait"
    );
    // A subshell's traps are its own.
    subshell_traps_leave_the_parents_alone: Case::posix_only(
        "trap 'emit --stdout top' INT; (trap 'emit --stdout sub' INT); trap"
    );
    // `trap` prints the traps as commands that set them again.
    trap_lists_its_actions_as_commands: Case::posix_only(
        "trap 'emit --stdout t' TERM; trap 'x' INT; trap '' HUP; trap"
    );
    or_short_circuits: Case::posix_only("true || emit --stdout nope");
    or_runs_on_failure: Case::posix_only("false || emit --stdout yes");
    exit_status_propagates: Case::posix_only("emit --exit 7; emit --stdout \"rc=$?\"");
    exit_status_after_failure: Case::posix_only("false; emit --stdout \"rc=$?\"");
    // `exit` is the same command in both engines: it ends the script with its
    // operand, or with the last command's status when it has none.
    exit_ends_the_script_with_its_status: Case::posix("echo hi; exit 3; echo no")
        .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    exit_without_a_status_keeps_the_last_status: Case::posix("false; exit; echo no")
        .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    // `exec` replaces the shell process, so the command it starts keeps the
    // shell's pid. A shell that only waits for the command reports a different
    // one and prints nothing.
    exec_replaces_the_shell_process: Case::native(
        r#"a=$$; exec sh -c 'test "$$" = "$0" && echo replaced' "$a""#,
        "replaced\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    exec_failure_leaves_the_shell: Case::native(
        "exec definitely_not_a_command_z9; echo after",
        "",
        127,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .expect_diagnostic();
    // A pipeline stage is conceptually a child of the shell, so its `exec`
    // cannot take the shell's process with it.
    exec_in_a_pipeline_leaves_the_shell_running:
        Case::posix_only("exec true | cat; echo alive");
    exec_in_a_substitution_leaves_the_shell_running:
        Case::posix_only("x=$(exec echo captured); echo \"$x\"; echo alive");
    pipeline_passes_data: Case::posix_only("printf 'b\\na\\n' | /usr/bin/sort");
    pipeline_status_is_last_stage:
        Case::posix_only("emit --exit 3 | emit --exit 7; emit --stdout \"rc=$?\"");
    pipeline_status_ignores_earlier_failure:
        Case::posix_only("emit --exit 3 | emit --exit 0; emit --stdout \"rc=$?\"");
    // With pipefail, choose the rightmost failing stage, not the first one.
    pipefail_uses_rightmost_failure: Case::posix_only(
        "set -o pipefail; emit --exit 3 | emit --exit 7 | emit --exit 0; emit --stdout \"rc=$?\"",
    )
    .bash_only();
    subshell_runs: Case::posix_only("(emit --stdout sub)");
    // `wait` reports the job's own status, including a signal death. POSIX
    // fixes only that the latter exceeds 128 and that `kill -l` names it; the
    // job-death notice some shells print is unspecified, so it is discarded.
    wait_reports_the_job_status: Case::posix_only(
        "sh -c 'exit 7' & wait $!; emit --stdout \"rc=$?\"; \
         sh -c 'kill -9 $$' & wait $! 2>/dev/null; emit --stdout \"$(kill -l $?)\"",
    );
    // `cd` and `pwd` are logical: the path travelled, not the resolved one.
    cd_is_logical_through_a_symlink: Case::posix_only(
        "ln -s dir link && cd link && emit --stdout \"$(basename \"$(pwd)\") $(basename \"$(pwd -P)\")\"; cd .. && emit --stdout \"$(basename \"$PWD\")\" > /dev/null",
    );
    cd_dash_prints_the_new_directory: Case::posix_only("cd dir && cd .. && cd - | sed 's,.*/,,'");
    cd_follows_cdpath_and_prints_it:
        Case::posix_only("mkdir -p dir/deep && CDPATH=dir && cd deep | sed 's,.*/,,'");
    subshell_cd_isolated: Case::posix_only(
        "(cd dir && emit --stdout ok); emit --stdout \"pwd=$(basename \"$PWD\")\"",
    );
    function_and_return_status:
        Case::posix_only("f() { emit --stdout in; return 3; }; f; emit --stdout \"rc=$?\"");
    local_variable_in_function:
        Case::posix_only("f() { local x=1; emit --stdout \"$x\"; }; f").exact_stderr();
    // `local` declares a shell variable scoped to the call it was declared in.
    local_does_not_leak_out_of_the_function:
        Case::posix_only("f() { local x=1; }; f; argvdump \"${x-unset}\"");
    while_read_loop:
        Case::posix_only("while read -r line; do emit --stdout \"[$line]\"; done < a.txt");
    for_over_glob: Case::posix_only("for f in *.rs; do emit --stdout \"$f\"; done");
    case_matches_glob: Case::posix_only("case a.rs in *.rs) emit --stdout rust;; esac");
    if_with_test:
        Case::posix_only("if [ -f a.rs ]; then emit --stdout yes; else emit --stdout no; fi");
    // --- native pipelines over processes -----------------------------------
    // A builtin's output reaches an external reader's stdin through the pipe.
    native_pipeline_feeds_an_external_reader: Case::native(
        "echo hello | sh -c 'read line; echo \"got: $line\"'",
        "got: hello\n",
        0,
    );
    // An endless producer stops once its consumer has taken what it needs:
    // the pipeline finishes instead of running into the deadline.
    endless_producer_stops_when_the_builtin_consumer_is_done:
        Case::native("yes | head -n 3", "y\ny\ny\n", 0);
    endless_producer_stops_when_the_external_consumer_exits:
        Case::native("yes | /usr/bin/head -n 3", "y\ny\ny\n", 0);
    // `cat` passes its input through unchanged, so a final line without a
    // newline stays without one, whoever wrote it and wherever it goes next.
    cat_passes_an_unterminated_line_through_unchanged: Case::posix(
        "sh -c 'printf x' | cat; sh -c 'printf y' | cat | cat; emit --stdout end",
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    // `2>&1` puts stderr into the pipe, where a native stage consumes it; the
    // terminal's stderr stays silent.
    merged_stderr_reaches_a_native_stage: Case::native(
        "sh -c 'echo oops >&2' 2>&1 | grep oops",
        "oops\n",
        0,
    );
    // `2>&1` moves the bytes themselves, so the stage after it decodes them
    // like any other byte stream.
    merged_bytes_reach_a_typed_stage_as_records: Case::native(
        "sh -c 'cat one.json' 2>&1 | map id",
        "{\"id\":7}\n",
        0,
    )
    .tree(&[("one.json", "{\"id\": 7}\n")]);
    // `1>&2` is a stderr write, and bytes stay bytes: nothing is framed or
    // re-rendered on the way there.
    stdout_bytes_redirected_to_stderr_keep_their_bytes:
        Case::posix("sh -c 'printf hi' 1>&2").engines(&[Engine::Native, Engine::Posix]);
    // `$!` is empty until a list has been run in the background.
    background_process_id_is_empty_before_any_job:
        Case::posix("emit --stdout \"P=[$!]\"").engines(&[Engine::Posix, Engine::Auto]);
    // `$!` names the job's own process, so killing it spares the shell.
    killing_the_background_process_spares_the_shell: Case::posix(
        "sleep 5 & P=$!; kill -9 $P; emit --stdout \"kill=$?\"; wait $P 2>/dev/null; emit --stdout \"survived $(kill -l $?)\""
    )
    .engines(&[Engine::Posix, Engine::Auto]);
    // A single external utility runs in the reported process itself, so the
    // PID `$!` reports is the utility's own.
    background_simple_utility_runs_in_the_reported_process: Case::posix(
        r#"sh -c 'echo $$ > pid; exec sleep 5' & p=$!; sleep 0.2; [ "$(cat pid)" = "$p" ] && echo same; kill "$p"; wait; echo done"#,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    // The final-command marker belongs to the top-level dispatch only: a
    // function, alias, or eval body still runs every command it contains.
    native_function_body_runs_after_a_background_job: Case::native(
        "fn f { /bin/echo one; /bin/echo two }\nf &\nwait",
        "one\ntwo\n",
        0,
    );
    posix_function_body_runs_after_a_background_job: Case::posix(
        "f() { /bin/echo one; /bin/echo two; }\nf &\nwait",
    )
    .engines(&[Engine::Posix, Engine::Auto])
    .bash_only();
    posix_eval_body_runs_after_a_background_job: Case::posix(
        "eval '/bin/echo a; /bin/echo b' &\nwait",
    )
    .engines(&[Engine::Posix, Engine::Auto])
    .bash_only();
    posix_alias_body_runs_after_a_background_job: Case::native(
        "alias f='/bin/echo one; /bin/echo two'\nf &\nwait",
        "one\ntwo\n",
        0,
    )
    .engines(&[Engine::Posix]);
    // A path names the utility directly, whether absolute or relative.
    absolute_path_utility_runs_in_the_reported_process: Case::posix(
        r#"/bin/sh -c 'echo $$ > pid; exec sleep 5' & p=$!; sleep 0.2; [ "$(cat pid)" = "$p" ] && echo same; kill "$p"; wait; echo done"#,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    relative_path_utility_runs_in_the_reported_process: Case::posix(
        r#"chmod +x prog; ./prog & p=$!; sleep 0.2; [ "$(cat pid)" = "$p" ] && echo same; kill "$p"; wait; echo done"#,
    )
    .tree(&[("prog", "#!/bin/sh\necho $$ > pid\nexec sleep 5\n")])
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    // Redirections and assignments are applied before the child execs.
    redirected_utility_runs_in_the_reported_process: Case::posix(
        r#"sh -c 'echo $$ > pid; exec sleep 5' >out & p=$!; sleep 0.2; [ "$(cat pid)" = "$p" ] && echo same; kill "$p"; wait; echo done"#,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    assigned_utility_runs_in_the_reported_process: Case::posix(
        r#"VAR=x sh -c 'echo "$$ $VAR" > pid; exec sleep 5' & p=$!; sleep 0.2; [ "$(cat pid)" = "$p x" ] && echo same; kill "$p"; wait; echo done"#,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    // A subshell gets the same replacement for its final external command.
    subshell_utility_runs_in_the_reported_process: Case::posix(
        r#"( sh -c 'echo $$ > pid; exec sleep 5' ) & p=$!; sleep 0.2; [ "$(cat pid)" = "$p" ] && echo same; kill "$p"; wait; echo done"#,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    // An EXIT trap is work the child must still do, so it keeps fork-and-wait.
    child_exit_trap_still_runs: Case::posix(
        r#"( trap 'echo exit' EXIT; sleep 0.2 ) & wait; echo done"#,
    )
    .engines(&[Engine::Posix, Engine::Auto])
    .bash_only();
    // Background external stdout keeps its bytes; structured commands stay on
    // the fork-and-wait path that performs the native output translation.
    background_external_json_stdout_keeps_its_bytes: Case::posix(
        r#"sh -c 'printf "{\"a\":1}\n"' & wait"#,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
    .bash_only();
    // Structured commands keep the child shell that translates their output.
    structured_background_output_keeps_the_native_translation: Case::native(
        "rg pattern & wait",
        "{\"file\":\"file.txt\",\"line\":1,\"content\":\"pattern\"}\n",
        0,
    )
    .stubs(&[("rg", "#!/bin/sh\nprintf 'file.txt:1:pattern\\n'\n")]);
    // A shell function named `exec` must not shadow the real builtin used by
    // the child's final-command replacement.
    exec_function_does_not_shadow_the_background_rewrite: Case::native(
        r#"exec() { echo shadowed; }; sh -c 'echo $$ > pid; exec sleep 1' & p=$!; sleep 0.2; [ -f pid ] && echo executed; kill "$p" 2>/dev/null; kill "$(cat pid)" 2>/dev/null; wait 2>/dev/null; echo done"#,
        "executed\ndone\n",
        0,
    )
    .engines(&[Engine::Posix]);
    // Killing the utility ends it immediately: no orphan keeps the shell's
    // output open after `wait`.
    killing_a_background_utility_ends_promptly:
        Case::posix("sleep 5 & kill -9 $!; wait 2>/dev/null; echo done")
            .engines(&[Engine::Native, Engine::Posix, Engine::Auto])
            .bash_only();
    // A background list runs while the shell carries on: the job blocks until
    // the shell, which would otherwise wait for it, opens the fifo.
    background_list_runs_asynchronously: Case::posix_only(
        "mkfifo gate; (read x < gate; emit --stdout \"job $x\") & emit --stdout shell; echo go > gate; wait"
    );
    jobs_lists_a_running_background_job: Case::posix_only(
        "sleep 1 & jobs > jobs.txt; wait; grep -c 'Running.*sleep 1' jobs.txt"
    )
    .bash_only();
    disown_removes_the_job_from_the_table:
        Case::posix_only("sleep 1 & disown; jobs; emit --stdout done").bash_only();
    subshell_isolates_state_and_returns_its_status: Case::posix_only(
        "x=outer; (x=inner; emit --stdout \"in=$x\"; exit 3); emit --stdout \"rc=$? out=$x\""
    );
    subshell_is_a_pipeline_stage:
        Case::posix_only("(emit --stdout a; emit --stdout b) | /usr/bin/sort -r");
    brace_group_runs_in_the_current_shell: Case::posix(
        r##"X=original
{ X=modified; echo brace: $X; }
echo parent: $X"##,
    )
    .exact_stderr();
    pipeline_stage_assignments_stay_in_the_stage: Case::posix(
        r##"VAR=initial
echo hello | { VAR=mutated; }
printf '%s\n' "$VAR""##,
    )
    .exact_stderr();
    pipelines_run_through_substitutions_functions_and_groups: Case::posix(
        r##"res=$(printf "%s\n" apple banana cherry | grep an)
printf '%s\n' "$res"
res=$(printf "%s\n" 30 10 20 | sort -n | head -n 1)
printf '%s\n' "$res"
gen() { echo alpha; echo beta; echo gamma; }
res=$(gen | grep bet)
printf '%s\n' "$res"
res=$({ echo line1; echo line2; } | grep 2)
printf '%s\n' "$res""##,
    )
    .exact_stderr();
    // A utility's output arrives whole whatever the pauses inside it.
    an_external_commands_output_is_complete_across_its_pauses: Case::posix(
        "sh -c 'printf first; sleep 0.05; printf second'",
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    // A producer far larger than the pipe between the stages is read to its
    // end by the consumer, and the consumer's own output follows in order.
    a_long_script_piped_into_a_shell_runs_to_its_prompt_line: Case::posix(
        r##"sh -c 'for i in $(seq 1 500); do echo "echo Line $i"; done; echo "echo Pi Installer Mock"; echo "echo Install Node? [Y/n]"' | sh | tail -n 3
sh -c 'for i in $(seq 1 500); do echo "echo Line $i"; done' | sh | grep -c Line"##,
    )
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
}
