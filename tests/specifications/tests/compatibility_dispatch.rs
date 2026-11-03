// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Default (auto) mode: the path a coding agent's commands actually take.
//!
//! Expectations here are POSIX ones, because that is the compatibility
//! target. A native-engine defect that silently replaces correct POSIX
//! behaviour shows up as a failure here.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // Each of these also asserts *which* engine ran: native owns this
    // syntax, so diverting would be a routing defect even where the bytes
    // happen to agree.
    simple_command: Case::posix("argvdump abc")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    single_quoted_glob: Case::posix("argvdump '*.rs'")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    double_quoted_glob: Case::posix("argvdump \"*.rs\"")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    // The mixed case under the POSIX oracle: only the unquoted `*.rs` may
    // glob, so bash/dash judge whether the quoted `*` really stayed data.
    mixed_quoted_glob: Case::posix("argvdump foo'*'*.rs")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    quoted_metacharacters: Case::posix("argvdump 'a;b|c>d'")
        .engines(&[Engine::Auto])
        .expect_engine(Engine::Posix);
    // Field splitting is the one divergence with *no* routing expectation,
    // and that is a decision, not an oversight: it depends on the value, not
    // the syntax — `$BAR` splits, `$HOME` does not, and both are the same
    // word. Diverting every unquoted expansion would hijack native's own
    // words, where a list in argv is deliberately one argument. See
    // `crates/fshell-engine/src/compat.rs` and the divergence table in
    // `docs/LANGUAGE.md`. Native does not field-split: an unquoted expansion
    // stays the typed value it already was, so the router keeps this native
    // rather than divert to POSIX. POSIX owns splitting (see
    // `word/unquoted-parameter-splits`).
    unquoted_parameter_stays_one_value:
        Case::native("BAR=\"a b\"; argvdump $BAR", "argc=1\narg[0]=\"a b\"\n", 0)
            .engines(&[Engine::Native])
            .expect_engine(Engine::Native);
    assignment_looking_argument: Case::posix("argvdump n=1").engines(&[Engine::Auto]);
    // `$?` is native's own feature, and these assert the value *and* that
    // the router keeps native: a wrong status is a bug to fix, never a
    // reason to divert, or the routing table would become a list of native
    // bugs. Both engines run, so the value and the dispatch are independent.
    exit_status_after_failure: Case::posix("false; emit --stdout \"rc=$?\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    exit_status_after_success: Case::posix("true; emit --stdout \"rc=$?\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    exit_status_cleared_by_success: Case::posix("false; true; emit --stdout \"rc=$?\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // The status must belong to the *previous* command, not to a later one:
    // the second `emit` reports the first `emit`, so `a=1` then `b=0`.
    exit_status_advances_per_statement:
        Case::posix("false; emit --stdout \"a=$?\"; emit --stdout \"b=$?\"")
            .engines(&[Engine::Native, Engine::Auto])
            .expect_engine(Engine::Posix);
    exit_status_embedded_in_word: Case::posix("false; emit --stdout \"x$?y\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    exit_status_unquoted: Case::posix("false; emit --stdout rc=$?")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    exit_status_from_instrument: Case::posix("emit --exit 5; emit --stdout \"rc=$?\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // `$?` must survive the whole expansion phase: another command running
    // inside the same word must not disturb it. This carries a literal
    // expectation rather than an oracle because the reference shells
    // disagree — bash re-reads `$?` after each substitution (`c=0`), while
    // dash keeps the value the word started with (`c=1`) and native matches
    // dash. On a contested expectation fsh is pinned to its own documented
    // behaviour rather than judged either way.
    exit_status_stable_during_expansion: Case::native(
        "false; emit --stdout \"a=$? b=$(echo sub) c=$?\"",
        "a=1 b=sub c=1\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A command that cannot be found is a command failure, not an engine
    // failure: native reports it and carries on with 127, exactly as the
    // reference shells do. These judge the behaviour an oracle can model,
    // and never the wording — the diagnostic text is native's own.
    command_not_found_continues: Case::posix("nosuchcmd; emit --stdout \"rc=$?\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    command_not_found_status_then_success:
        Case::posix("nosuchcmd; emit --stdout \"a=$?\"; emit --stdout \"b=$?\"")
            .engines(&[Engine::Native, Engine::Auto])
            .expect_engine(Engine::Posix);
    // The status must drive control flow rather than being swallowed, and
    // the script's own exit status must carry it.
    command_not_found_short_circuits_and: Case::posix("nosuchcmd && emit --stdout no")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    command_not_found_runs_or: Case::posix("nosuchcmd || emit --stdout recovered")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // Non-fatal is not the same as ignored: it still trips errexit.
    command_not_found_sets_errexit: Case::posix("set -e; nosuchcmd; emit --stdout unreachable")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    command_not_found_in_substitution: Case::posix("emit --stdout \"x=$(nosuchcmd)y\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // A builtin is a command like any other: when it fails it leaves a
    // status and its diagnostic follows its stderr, so `2>/dev/null`
    // silences it and the script carries on. (dash reports 2 for a failed
    // `cd`, bash 1, so native's status is pinned literally.)
    builtin_failure_is_a_status_despite_redirect: Case::native(
        "cd /nonexistent 2>/dev/null; emit --stdout \"rc=$?\"",
        "rc=1\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    builtin_failure_in_pipeline_keeps_last_stage_status: Case::native(
        "cd /nonexistent 2>/dev/null | emit --exit 0; emit --stdout \"rc=$?\"",
        "rc=0\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // Non-fatal is not ignored: a failed builtin trips errexit.
    builtin_failure_trips_errexit: Case::native(
        "set -e; emit --stdout f; cd /nonexistent 2>/dev/null; emit --stdout unreachable",
        "f\n",
        1,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // The shell's own failures — evaluating a native expression, not
    // running a command — still end the script; redirection cannot turn
    // them into a status.
    engine_failure_aborts_despite_redirect: Case::native(
        "emit --stdout f; emit --stdout $(( 1 / 0 )) 2>/dev/null; emit --stdout unreachable",
        "f\n",
        1,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native)
    .expect_diagnostic();
    // A diagnostic is not pipeline data: `cat` receives nothing to print, and
    // the failure does not leak into stdout.
    command_not_found_is_not_piped_as_data: Case::posix("nosuchcmd | cat; echo $?")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // POSIX takes the last command's status, so a later successful stage keeps
    // the pipeline at 0 even though an earlier stage could not be found.
    command_not_found_keeps_last_stage_status: Case::posix("nosuchcmd | emit --exit 0; echo $?")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // `pipefail` reports the rightmost stage that failed, not the last stage —
    // the shape a single shared status slot could not represent. It is a bash
    // extension, so bash is the only reference that can judge it.
    pipefail_reports_earlier_failure:
        Case::posix("set -o pipefail; emit --exit 1 | emit --exit 0; echo $?")
            .bash_only()
            .engines(&[Engine::Native, Engine::Auto]);
    pipefail_reports_last_failure:
        Case::posix("set -o pipefail; emit --exit 0 | emit --exit 1; echo $?")
            .bash_only()
            .engines(&[Engine::Native, Engine::Auto]);
    // Without `pipefail`, the pipeline's status is its last stage's.
    last_stage_status_without_pipefail: Case::posix("emit --exit 1 | emit --exit 0; echo $?")
        .engines(&[Engine::Native, Engine::Auto]);
    // A composite statement publishes the status of the statement it executed
    // last, rather than resetting to 0 because it returned normally.
    composite_if_publishes_body_status: Case::native(
        "if true { emit --exit 4 }; emit --stdout \"rc=$?\"",
        "rc=4\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_if_without_a_branch_succeeds: Case::native(
        "if false { emit --exit 4 }; emit --stdout \"rc=$?\"",
        "rc=0\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_if_else_publishes_the_taken_branch: Case::native(
        "if false { emit --exit 4 } else { emit --exit 5 }; emit --stdout \"rc=$?\"",
        "rc=5\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_nested_publishes_last_child: Case::native(
        "if true { if true { emit --exit 10 } }; emit --stdout \"rc=$?\"",
        "rc=10\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_loop_publishes_body_status: Case::native(
        "while true { emit --exit 6; break }; emit --stdout \"rc=$?\"",
        "rc=6\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_loop_without_iterations_succeeds: Case::native(
        "while false { emit --exit 6 }; emit --stdout \"rc=$?\"",
        "rc=0\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_for_publishes_body_status: Case::native(
        "for x in \"1\" { emit --exit 7 }; emit --stdout \"rc=$?\"",
        "rc=7\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    composite_unsafe_publishes_body_status: Case::native(
        "unsafe { emit --exit 9 }; emit --stdout \"rc=$?\"",
        "rc=9\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    composite_try_publishes_body_status: Case::native(
        "try { emit --exit 8 } catch |e| { }; emit --stdout \"rc=$?\"",
        "rc=8\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A command that exists but cannot be started is POSIX status 126, and the
    // statement carries on.
    unexecutable_command_is_status_126: Case::posix("./notexec; echo \"rc=$?\"")
        .files(&["notexec"])
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // A destination that cannot be written is a command-level failure: status
    // 1 and the statement continues. Bash and dash disagree on the status
    // (1 vs 2), so fsh follows bash and pins that choice here rather than
    // against a contested oracle.
    redirect_unwritable_stdout_continues: Case::native(
        "emit --stdout x > /nonexistent/dir/f; echo \"rc=$?\"",
        "rc=1\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native)
    .expect_diagnostic();
    redirect_unwritable_stderr_continues: Case::native(
        "emit --stdout x 2> /nonexistent/dir/f; echo \"rc=$?\"",
        "rc=1\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native)
    .expect_diagnostic();
    // A command substitution contributes output *bytes*: newline-separated,
    // with its trailing newlines stripped, exactly as POSIX strips `$(...)`.
    substitution_text_strips_trailing_newline:
        Case::posix("emit --stdout \"x=$(emit --stdout hi)y\"")
            .engines(&[Engine::Native, Engine::Auto])
            .expect_engine(Engine::Posix);
    substitution_keeps_inner_newlines: Case::posix("emit --stdout \"x=$(printf 'a\\nb')y\"")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // Native command substitution parses its body as a statement list, so a
    // redirection, a command list, an and-or list and an assignment are all
    // accepted the way POSIX allows.
    substitution_accepts_a_redirection:
        Case::posix("emit --stdout \"x=$(ls > /dev/null)y\"").engines(&[Engine::Native]);
    substitution_accepts_two_commands:
        Case::posix("emit --stdout \"x=$(emit --stdout a; emit --stdout b)y\"")
            .engines(&[Engine::Native]);
    substitution_accepts_and_or:
        Case::posix("emit --stdout \"x=$(emit --stdout a && emit --stdout b)y\"")
            .engines(&[Engine::Native]);
    substitution_accepts_an_assignment:
        Case::posix("echo \"[$(PATH=/tmp)]\"").engines(&[Engine::Native]);
    printf_format_reuse: Case::posix("printf '%s\\n' a b c")
        .engines(&[Engine::Native, Engine::Auto])
        .expect_engine(Engine::Posix);
    // The same rule for a command substitution: its bytes are one value in
    // native, and POSIX owns splitting them.
    unquoted_command_substitution_stays_one_value:
        Case::native("argvdump $(printf 'a b')", "argc=1\narg[0]=\"a b\"\n", 0)
            .engines(&[Engine::Native])
            .expect_engine(Engine::Native);
    real_world_find: Case::posix("find . -name '*.rs' -not -path './target/*' | /usr/bin/sort")
        .engines(&[Engine::Auto]);
    if_then_fi: Case::posix("if [ -f a.rs ]; then emit --stdout yes; fi").engines(&[Engine::Auto]);
    for_do_done:
        Case::posix("for f in *.rs; do emit --stdout \"$f\"; done").engines(&[Engine::Auto]);
}
