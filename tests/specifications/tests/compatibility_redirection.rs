// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Redirection wiring, duplication and ordering.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    stdout_to_file: Case::posix_only("emit --stdout payload > out.txt").files(&["out.txt"]);
    // A redirect target must be established before the command runs, whether
    // or not the command writes anything. `: > file` is the idiomatic way to
    // create or truncate a file, so a lazily-opened target breaks a very
    // common idiom (as well as `> build.log` on a silent command).
    silent_command_still_creates_target: Case::posix_only(": > created.txt; if [ -f created.txt ]; then emit --stdout exists; else emit --stdout missing; fi")
    .files(&["created.txt"]);
    silent_command_still_truncates_target: Case::posix_only("emit --stdout payload > truncated.txt; : > truncated.txt; if [ -s truncated.txt ]; then emit --stdout nonempty; else emit --stdout empty; fi")
    .files(&["truncated.txt"]);
    append_to_file:
        Case::posix_only("emit --stdout one > f.txt; emit --stdout two >> f.txt").files(&["f.txt"]);
    stderr_to_file: Case::posix_only("emit --stderr err 2> err.txt")
        .files(&["err.txt"])
        .exact_stderr();
    stderr_to_devnull: Case::posix_only("emit --stderr err 2> /dev/null").exact_stderr();
    stdout_to_devnull: Case::posix_only("emit --stdout out > /dev/null");
    // `2>&1` must merge stderr into whatever stdout currently is.
    stderr_merged_to_stdout: Case::posix_only("emit --stdout o --stderr e 2>&1").exact_stderr();
    // Ordering matters: `> out 2>&1` sends both streams to the file...
    stdout_then_merge_sends_both_to_file:
        Case::posix_only("emit --stdout o --stderr e > both.txt 2>&1")
            .files(&["both.txt"])
            .exact_stderr();
    // ...while `2>&1 > out` merges first (keeping stderr on the terminal)
    // and only then redirects stdout. The two must stay distinguishable.
    merge_then_stdout_keeps_stderr: Case::posix_only("emit --stdout o --stderr e 2>&1 > both2.txt")
        .files(&["both2.txt"])
        .exact_stderr();
    stdout_file_and_stderr_terminal: Case::posix_only("emit --stdout o --stderr e 1> out3.txt")
        .files(&["out3.txt"])
        .exact_stderr();
    stderr_merged_into_pipeline:
        Case::posix_only("emit --stdout o --stderr e 2>&1 | /usr/bin/sort").exact_stderr();
    stdout_merged_to_stderr: Case::posix_only("emit --stdout o --stderr e 1>&2").exact_stderr();
    merge_then_restore_to_stderr:
        Case::posix_only("emit --stdout o --stderr e 1>&2 2>&1").exact_stderr();
    close_stderr: Case::posix_only("emit --stdout o --stderr e 2>&-").exact_stderr();
    // Unredirected stderr is output, not failure: the command's own bytes
    // must reach the terminal with its status intact, on both engines.
    stderr_unredirected_passthrough: Case::posix("emit --stderr err").exact_stderr();
    // Rerouted stdout (`1>&2`) travels the stderr channel as stream
    // content, so it must not abort the statement either.
    stdout_rerouted_to_stderr_passthrough: Case::posix("emit --stdout o 1>&2").exact_stderr();
    // `&>` is a bash extension, so bash alone is the oracle.
    both_to_file: Case::posix_only("emit --stdout o --stderr e &> both3.txt")
        .bash_posix_only()
        .files(&["both3.txt"])
        .exact_stderr();
    // `>& file` with no leading descriptor is the other both-streams spelling.
    // bash keeps it in POSIX mode while dash rejects it, so bash alone judges.
    both_to_file_via_gt_amp:
        Case::posix_only("emit --stdout o --stderr e >& both4.txt")
            .bash_posix_only()
            .files(&["both4.txt"])
            .exact_stderr();
    // A leading descriptor keeps `N>&word` a duplication: a non-numeric word
    // is an ambiguous redirect, not a file name.
    descriptor_redirect_refuses_a_file_name:
        Case::posix_only("emit --stdout o 2>& both5.txt")
            .bash_posix_only()
            .files(&["both5.txt"]);
    // A builtin's own diagnostics must follow the descriptors it was given,
    // not escape to the process's stderr. `> /dev/null 2>&1` sends both to
    // /dev/null, so a correct shell is silent on both streams. The trailing
    // `emit` pins the exit status, because dash and bash disagree about the
    // status of a bare failed `cd`.
    builtin_diagnostic_follows_redirection:
        Case::posix_only("cd /definitely-not-a-directory > /dev/null 2>&1; emit --stdout done")
            .exact_stderr();
    subshell_stderr_merged: Case::posix_only("(emit --stderr e) 2>&1").exact_stderr();
    non_standard_descriptor: Case::posix_only("emit --stdout o 3> fd3.txt").files(&["fd3.txt"]);
    // --- the descriptor table ----------------------------------------------
    // Descriptors are open file descriptions shared by every command that
    // inherits them: input is consumed only as far as each reader reads.
    group_input_shares_one_offset:
        Case::posix_only("{ read -r a; read -r b; } < lines.txt; emit --stdout \"$a|$b\"");
    while_read_from_file_iterates:
        Case::posix_only("while read -r l; do emit --stdout \"[$l]\"; done < lines.txt");
    while_read_from_pipe_iterates:
        Case::posix_only("printf 'x\\ny\\n' | while read -r l; do emit --stdout \"[$l]\"; done");
    piped_group_reads_successive_lines:
        Case::posix_only("printf '1\\n2\\n' | { read -r a; read -r b; emit --stdout \"$a$b\"; }");
    heredoc_loop_body_command_does_not_consume_input: Case::posix_only(
        "while read -r l; do emit --stdout \"<$l>\"; done <<EOF\nfirst\nsecond\nEOF",
    );
    heredoc_is_seekable_for_head: Case::posix_only("{ head -n 1; cat; } <<EOF\na\nb\nc\nEOF");
    exec_persists_descriptors:
        Case::posix_only("exec 3> fd3.txt; emit --stdout via3 >&3; exec 3>&-; cat fd3.txt")
            .files(&["fd3.txt"]);
    exec_redirects_the_shell_itself:
        Case::posix("exec > log.txt; emit --stdout hidden; exec >&2; cat log.txt >&2")
            .files(&["log.txt"])
            .exact_stderr()
            .expect_engine(Engine::Posix);
    exec_redirect_error_is_fatal: Case::posix("exec > missing/out\nemit --stdout after\n")
        .bash_posix_only()
        .expect_engine(Engine::Posix);
    read_from_high_descriptor: Case::posix_only(
        "exec 4< lines.txt; read -r a <&4; read -r b <&4; emit --stdout \"$a/$b\"",
    );
    // A subshell runs as a child shell, which must adopt the descriptors its
    // parent hands it rather than start with only 0, 1 and 2.
    subshell_shares_a_high_descriptor: Case::posix_only(
        "exec 4< lines.txt; (read -r a <&4; emit --stdout \"sub=$a\"); read -r b <&4; emit --stdout \"parent=$b\"",
    );
    closed_descriptor_fails_only_the_command:
        Case::posix_only("emit --stdout x >&9 || emit --stdout failed; emit --stdout after");
    function_definition_redirect_applies_per_call:
        Case::posix_only("f() { emit --stdout in-f; } > fout.txt; f; cat fout.txt")
            .files(&["fout.txt"]);
    // POSIX requires only that the refused redirection fail, not its status.
    noclobber_refuses_and_clobber_overrides: Case::posix_only(
        "set -C; : > nc.txt; emit --stdout b > nc.txt || emit --stdout refused; \
         emit --stdout c >| nc.txt; cat nc.txt",
    )
    .files(&["nc.txt"]);
    // Native `noclobber` refuses `>` onto an existing file, for a command's
    // output and a value alike, and still allows `>>`.
    native_noclobber_refuses_overwriting_and_allows_appending: Case::native(
        "echo hello > f.txt; setopt noclobber; echo x > f.txt; echo \"first=$?\"; \
         let v = \"w\"; $v > f.txt; echo \"second=$?\"; $v >> f.txt; cat f.txt",
        "first=1\nsecond=1\nhello\nw\n",
        0,
    )
    .expect_diagnostic();
    builtin_write_to_closed_pipe_ends_the_stage:
        Case::posix_only("while :; do echo y; done | head -n 2");
    // --- here-document lines -------------------------------------------------
    // Every body on a command line follows the newline that ends the line,
    // in header order, so one line may declare several here-documents.
    two_heredocs_on_one_line:
        Case::posix("cat <<A; cat <<B\none\nA\ntwo\nB\n").expect_engine(Engine::Posix);
    heredoc_bodies_pair_across_and_chain:
        Case::posix("cat <<A && cat <<B\none\nA\ntwo\nB\n").expect_engine(Engine::Posix);
    heredoc_body_may_start_with_a_blank_line:
        Case::posix("cat <<A\n\nx\nA\n").expect_engine(Engine::Posix);
    native_heredoc_in_block_reads_body_after_the_line:
        Case::native("if true { cat <<EOF }\nhello\nEOF\n", "hello\n", 0)
            .engines(&[Engine::Native, Engine::Auto])
            .expect_engine(Engine::Native);
    native_heredoc_inside_substitution: Case::native("echo $(cat <<EOF\nhi\nEOF\n)", "hi\n", 0)
        .engines(&[Engine::Native])
        .expect_engine(Engine::Native);
    // The body is the bytes it holds, so a stage that reads records decodes
    // the whole document instead of one value per line.
    native_heredoc_reaches_a_typed_stage_as_one_document: Case::native(
        "@json <<EOF | map id\n[\n {\"id\": 1},\n {\"id\": 2}\n]\nEOF\n",
        "{\"id\":1}\n{\"id\":2}\n",
        0,
    )
    .engines(&[Engine::Native])
    .expect_engine(Engine::Native);
    // A delimiter is one word after quote removal, and any quoted part
    // suppresses expansion in the body.
    native_heredoc_delimiter_is_a_word: Case::native("cat <<E.O.F\nbody\nE.O.F\n", "body\n", 0)
        .engines(&[Engine::Native])
        .expect_engine(Engine::Native);
    native_heredoc_quoted_delimiter_part_is_literal:
        Case::native("cat <<E\"O\"F\nbody $HOME\nEOF\n", "body $HOME\n", 0)
            .engines(&[Engine::Native])
            .expect_engine(Engine::Native);
    // Comparisons do not chain, so a bare `<` or `>` after a `filter`
    // condition redirects the stage instead of comparing again.
    filter_reads_a_redirected_file: Case::native(
        "filter a == 1 < in.ndjson | @json",
        "{\"a\":1}\n",
        0,
    )
    .tree(&[("in.ndjson", "{\"a\":1}\n{\"a\":2}\n")])
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    filter_from_a_missing_file_fails: Case::native(
        "filter 1 == 1 < missing.ndjson",
        "",
        1,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native)
    .expect_diagnostic();
    filter_writes_a_redirected_file: Case::native(
        "let xs = [{a: 1}, {a: 2}]; $xs | filter a < 2 > out.ndjson; cat out.ndjson",
        "{\"a\":1}\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    chained_comparison_is_rejected: Case::native("let x = 1 < 2 == true", "", 1)
        .expect_diagnostic();
    // Inside parentheses no redirection can follow, so `<` chains nothing.
    chained_comparison_in_a_group_is_rejected: Case::native(
        "let xs = [{a: 1}]; $xs | filter (a < 2 < 3) | @json",
        "",
        1,
    )
    .expect_diagnostic();
    // A condition joined by `and` still ends at a bare redirection.
    filter_with_and_writes_a_redirected_file: Case::native(
        "let xs = [{a: 1, b: 1}, {a: 1, b: 5}]; $xs | filter a == 1 and b < 2 > out.ndjson; cat out.ndjson",
        "{\"a\":1,\"b\":1}\n",
        0,
    );
    // A redirection that cannot be opened fails its own command; the rest
    // of the pipeline runs and the last command still decides the status.
    failed_redirect_fails_only_its_command:
        Case::posix("true > missing/out | emit --stdout after; emit --stdout \"rc=$?\"")
            .expect_engine(Engine::Posix);
    failed_redirect_in_the_last_command_decides_the_status:
        Case::posix("emit --stdout x | true > missing/out || emit --stdout failed")
            .expect_engine(Engine::Posix);
    command_not_found_does_not_decide_the_status:
        Case::posix("nosuchcmd_in_the_fixture | emit --stdout after; emit --stdout \"rc=$?\"")
            .expect_engine(Engine::Posix);
    // --- the native engine's redirections ---------------------------------
    // Applied left to right, exactly as in POSIX: `> file 2>&1` sends both
    // streams to the file...
    native_stdout_then_merge_sends_both_to_file: Case::native(
        "sh -c 'echo out; echo err >&2' > both.txt 2>&1; cat both.txt",
        "out\nerr\n",
        0,
    );
    // ...while `2>&1 > file` duplicates stderr onto the original stdout first.
    native_merge_then_stdout_keeps_stderr_on_the_original_stdout: Case::native(
        "sh -c 'echo out; echo err >&2' 2>&1 > out.txt; cat out.txt",
        "err\nout\n",
        0,
    );
    // A redirection belongs to the pipeline segment it is written in.
    native_redirection_binds_to_its_pipeline_segment: Case::native(
        "printf 'left\\n' > left.txt | cat; printf 'right\\n' | > right.txt cat; cat left.txt right.txt",
        "left\nright\n",
        0,
    );
    // A command-less redirection copies its input to its output byte for
    // byte, including NUL and bytes that are not UTF-8.
    native_bare_redirection_copies_bytes_exactly: Case::native(
        "printf '\\000\\377\\376\\200\\n' > in.bin; < in.bin > out.bin; cmp in.bin out.bin && emit --stdout identical",
        "identical\n",
        0,
    );
    // `>(consumer)` is a writable path whose bytes the consumer reads. The
    // consumer runs asynchronously in every shell, so the producer waits
    // (boundedly) for its effect before reporting it.
    output_process_substitution_feeds_its_consumer: Case::posix(
        "sh -c 'printf \"from-fifo\\n\" > \"$1\"; i=0; \
         while [ ! -s consumed.txt ] && [ $i -lt 40 ]; do sleep 0.05; i=$((i + 1)); done; \
         cat consumed.txt' _ >(cat > consumed.txt)",
    )
    .bash_only()
    .engines(&[Engine::Native, Engine::Posix, Engine::Auto]);
    process_substitution_is_a_word:
        Case::posix("diff <(printf 'a\\n') <(printf 'a\\n') && emit --stdout same")
            .bash_only()
            .expect_engine(Engine::Posix);
    // `<<-` strips leading tabs from the body and from the delimiter line.
    heredoc_dash_strips_leading_tabs: Case::posix(
        r##"cat <<- EOF
	one
		two
	EOF"##,
    )
    .exact_stderr();
    redirection_forms_write_append_and_group: Case::posix(
        r##"echo "hello world" > out.txt
res=$(cat out.txt)
printf '%s\n' "$res"
echo line1 > app.txt
echo line2 >> app.txt
cat app.txt
{ echo foo; echo bar; } > grp.txt
cat grp.txt"##,
    )
    .exact_stderr();
    // The references disagree on the failing status, so only that the command
    // failed is observed.
    a_missing_input_file_fails_the_command: Case::posix(
        r##"cat < nonexistent_path_xyz
[ $? -ne 0 ] && echo failed"##,
    );
    a_subshell_keeps_its_directory_and_variables_but_its_files_persist: Case::posix(
        r##"start=$(pwd)
(
  X=inner
  cd /
  echo "inside subshell" > "$start/sub.out"
)
test -z "$X" && echo x-unset
[ "$(pwd)" = "$start" ] && echo same-dir
cat sub.out"##,
    )
    .exact_stderr();
    // A native value is written one item per line; `>>` appends.
    native_value_redirection_writes_and_appends_one_item_per_line: Case::native(
        "let list = [1, 2, 3]; $list > out.txt; cat out.txt; let more = [4]; $more >> out.txt; cat out.txt",
        "1\n2\n3\n1\n2\n3\n4\n",
        0,
    );
    // `2>` receives a builtin's diagnostic text, the status survives, and a
    // value redirected only on stderr still reaches the output.
    native_stderr_redirection_receives_a_builtins_diagnostic: Case::native(
        "cd /fshell-missing 2> err.txt; echo status=$?; cat err.txt; \
         let kept = [100, 200]; $kept 2> none.txt; echo \"[$(cat none.txt)]\"",
        "status=1\n<command-line>:1:1: error[FSH-IO-001]: cd: /fshell-missing: No such file or directory\n100\n200\n[]\n",
        0,
    );
    // `&>` and `>&` send both streams to the file.
    native_both_streams_redirection_spellings_write_the_file: Case::native(
        "let a = [42]; $a &> both.txt; cat both.txt; let b = [24]; $b >& both.txt; cat both.txt",
        "42\n24\n",
        0,
    );
    native_both_streams_redirect_sends_stderr_too: Case::native(
        "sh -c 'echo out; echo err >&2' >& both.txt; cat both.txt",
        "out\nerr\n",
        0,
    );
    // A command and a command-less redirection both read a named file.
    native_input_redirection_feeds_a_command_and_a_bare_redirection: Case::native(
        "cat < a.txt > copy.txt; cat copy.txt; < lines.txt > again.txt; cat again.txt; \
         grep second < lines.txt > hit.txt; cat hit.txt",
        "alpha\nfirst\nsecond\nthird\nsecond\n",
        0,
    );
}
