// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX utilities and special built-ins observed through the shell:
//! `getopts`, `printf`, `test`, `read`, `type`, `alias`, `umask`, `ulimit`,
//! `shift`, `set`, `eval`, `exit`, `return`, `command`, `unset`, `hash` and `cd`, the
//! status a special built-in's error ends the shell with, alias substitution,
//! and `[[ ]]`'s arithmetic comparisons.
//!
//! `bash --posix` and `dash` must agree on every case that names no literal
//! expectation. Where one defines more than POSIX does, the case observes only
//! what both define, or states fsh's behaviour as a literal.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    // `getopts` reads explicit operands, so each parsed option, its argument and
    // the silent mode's `?` report are observable without a command line.
    getopts_walks_flags_and_option_arguments: Case::posix(
        r##"OPTIND=1
opts=""
while getopts "ab" opt -a -b; do
  opts="${opts}${opt}"
done
printf '%s %s\n' "$opts" "$OPTIND"
OPTIND=1
while getopts "f:" opt -f myfile; do
  printf '%s=%s\n' "$opt" "$OPTARG"
done
OPTIND=1
while getopts ":a:b" opt -x -a myval; do
  case "$opt" in
    \?) bad="$OPTARG";;
    a) a_val="$OPTARG";;
  esac
done
printf '%s %s\n' "$bad" "$a_val""##,
    )
    .exact_stderr();
    getopts_silent_mode_reports_a_missing_argument: Case::posix(
        r##"OPTIND=1
while getopts ":a:" opt -a; do
  printf '%s:%s\n' "$opt" "$OPTARG"
done"##,
    )
    .exact_stderr();
    printf_formats_pads_and_recycles_its_format: Case::posix(
        r##"printf 'Name: %s, Age: %d\n' Alice 30
printf '%s-%04d-%x\n' item 42 255
printf '%05d|%x|%o\n' 42 255 8
printf '(%s)' a b c
printf '\n'
printf '%b\n' 'hello\tworld'"##,
    )
    .exact_stderr();
    test_operators_report_their_status: Case::posix(
        r##"[ -n 'nonempty' ]; echo $?
[ -z 'nonempty' ]; echo $?
[ -z '' ]; echo $?
[ 10 -gt 5 ]; echo $?
[ 5 -lt 10 ]; echo $?
[ 'abc' = 'abc' ]; echo $?
[ 'abc' != 'abc' ]; echo $?"##,
    )
    .exact_stderr();
    // A usage error is status 2, distinct from a false comparison.
    test_rejects_a_non_number_in_an_integer_comparison: Case::posix(
        r##"test "not-a-number" -eq 0
echo $?"##,
    );
    // Two operands are a unary primary and its operand, and `-Q` is no
    // operator; one operand is a string, whatever it looks like.
    test_refuses_an_unknown_unary_operator: Case::posix("test -Q x");
    test_reads_a_lone_word_that_looks_like_an_option_as_a_string: Case::posix("test -Q");
    test_compares_modification_times_and_file_identity: Case::posix(
        r##": > older
: > newer
touch -t 200001010000 older
touch -t 202001010000 newer
ln newer hardlink
[ newer -nt older ]; echo $?
[ older -ot newer ]; echo $?
[ older -nt newer ]; echo $?
[ newer -ef hardlink ]; echo $?
[ newer -ef older ]; echo $?"##,
    )
    .exact_stderr();
    // `[[ ]]` is bash's extension of `test`; it takes the same file operators.
    extended_test_compares_modification_times_and_file_identity: Case::posix(
        r##": > older
: > newer
touch -t 200001010000 older
touch -t 202001010000 newer
ln newer hardlink
[[ newer -nt older ]]; echo $?
[[ older -nt newer ]]; echo $?
[[ newer -ef hardlink ]]; echo $?
[[ newer -ef older ]]; echo $?"##,
    )
    .bash_posix_only()
    .exact_stderr();
    read_gives_the_remainder_to_the_last_name: Case::posix(
        r##"echo "one two three four" | {
  read -r first second rest
  printf '<%s><%s><%s>\n' "$first" "$second" "$rest"
}"##,
    )
    .exact_stderr();
    type_names_the_kind_of_each_command: Case::posix(
        r##"my_dummy_fn() { :; }
type my_dummy_fn | grep -q function && echo function
type echo | grep -q builtin && echo builtin
type if | grep -q keyword && echo keyword"##,
    )
    .exact_stderr();
    // `--` ends the options, so the word after it is a name that resolves
    // nowhere; a reference shell whose `type` takes no `--` cannot state this.
    type_reads_a_word_after_double_dash_as_a_name: Case::posix("type -- -t")
        .bash_posix_only();
    // Only the status is observed: a reference shell's listing format differs from
    // the other's.
    alias_defines_and_unalias_removes: Case::posix(
        r##"alias greet='echo hi'
alias greet >/dev/null
echo $?
unalias greet
alias greet 2>/dev/null
echo $?"##,
    )
    .exact_stderr();
    // dash treats `-Q` as a name, so bash --posix alone states the status.
    alias_refuses_an_unknown_option: Case::posix("alias -Q").bash_posix_only();
    // XCU 2.3.1: a definition takes effect for the lines read after it.
    alias_expands_a_command_word_on_later_lines: Case::posix(
        "alias greet='echo hi'\ngreet there",
    )
    .exact_stderr();
    // The line holding the definition was read before it existed, so a use
    // there is an ordinary unknown command.
    alias_does_not_expand_on_the_line_that_defines_it: Case::posix(
        r##"alias greet='echo hi'; greet there 2>/dev/null
echo "same line: $?"
greet there"##,
    );
    alias_defined_inside_a_compound_command_applies_after_it: Case::posix(
        r##"if true; then
  alias late='echo late'
  late inside 2>/dev/null
  echo "inside: $?"
fi
late outside"##,
    );
    // A value ending in a blank makes the next word eligible too.
    alias_trailing_blank_makes_the_next_word_eligible: Case::posix(
        r##"alias say='echo ' name=world
say name
alias plain='echo'
plain name"##,
    )
    .exact_stderr();
    alias_chain_substitutes_each_link_once: Case::posix(
        "alias one='two' two='echo chained'\none",
    )
    .exact_stderr();
    // An alias is not substituted again inside its own value, so it can wrap
    // the command it is named for.
    alias_naming_its_own_command_does_not_recurse: Case::posix(
        "alias echo='echo wrapped'\necho x",
    )
    .exact_stderr();
    alias_cycle_ends_at_the_command_it_cannot_resolve: Case::posix(
        r##"alias cycle_a='cycle_b' cycle_b='cycle_a'
cycle_a 2>/dev/null
echo "status: $?""##,
    );
    alias_is_only_a_command_word_substitution: Case::posix(
        r##"alias e='echo aliased'
e a
X=1 e b
>/dev/null e hidden
2>/dev/null e c
echo e
for e in e; do echo "$e"; done
case e in e) echo matched;; esac"##,
    )
    .exact_stderr();
    alias_is_not_substituted_when_quoted: Case::posix(
        r##"alias echo='echo aliased'
\echo one
'echo' two
echo three"##,
    )
    .exact_stderr();
    alias_expands_after_every_operator_that_starts_a_command: Case::posix(
        r##"alias e='echo'
true && e and
false || e or
e pipe | cat
{ e group; }
(e subshell)
echo "$(e substitution)"
if e cond; then e then; fi"##,
    )
    .exact_stderr();
    alias_does_not_reach_a_here_document_body: Case::posix(
        "alias e='echo'\ncat <<END\ne body\nEND\ne after",
    )
    .exact_stderr();
    unalias_stops_substitution: Case::posix(
        r##"alias e='echo'
e before
unalias e
e after 2>/dev/null
echo "status: $?""##,
    );
    unalias_refuses_an_unknown_option: Case::posix("unalias -Q");
    alias_applies_to_text_run_by_eval: Case::posix(
        "alias e='echo'\neval 'e via eval'",
    )
    .exact_stderr();
    // A function body is read when the function is defined.
    alias_is_substituted_when_a_function_is_defined_not_when_it_runs: Case::posix(
        r##"alias e='echo'
defined_after() { e substituted; }
f() { e unsubstituted; }
unalias e
defined_after
f 2>/dev/null
echo "status: $?""##,
    );
    alias_defined_by_a_sourced_file_applies_to_the_script: Case::posix(
        r##"printf "alias e='echo'\n" > defs
. ./defs
e from the sourced file"##,
    )
    .exact_stderr();
    alias_reaches_a_background_job_and_a_subshell: Case::posix(
        r##"alias e='echo'
e background &
wait
(e subshell; e again)"##,
    )
    .exact_stderr();
    umask_reports_what_was_set: Case::posix(
        r##"umask 022
umask
umask 077
umask"##,
    )
    .exact_stderr();
    umask_refuses_an_unknown_option: Case::posix("umask -Q");
    ulimit_reports_a_positive_open_file_limit: Case::posix(
        r##"n=$(ulimit -n)
[ "$n" -gt 0 ] && echo positive"##,
    )
    .exact_stderr();
    shift_drops_leading_parameters: Case::posix(
        r##"set -- a b c d
shift 2
echo $1 $2 $#
shift
echo $1 $#"##,
    )
    .exact_stderr();
    // The references disagree on whether the shell survives the error, so it runs
    // in a subshell and only the failure is observed.
    shift_beyond_the_count_fails: Case::posix(
        r##"( set -- a; shift 2 ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    );
    set_assigns_the_positional_parameters: Case::posix(
        r##"set -- foo bar baz
echo $1 $2 $3
shift
echo $1 $#"##,
    )
    .exact_stderr();
    eval_runs_its_text_in_the_current_shell: Case::posix(
        r##"CMD='EVALUATED_VAR=yes'
eval $CMD
echo $EVALUATED_VAR
eval 'X=hello; echo $X'"##,
    )
    .exact_stderr();
    exit_rejects_a_non_number: Case::posix(
        r##"exit not-a-number"##,
    );
    command_reads_assignment_arguments_of_a_declaration_without_splitting: Case::posix(
        r##"value='one two'
command export FSH_COMMAND_DECL=$value
printf '<%s>\n' "$FSH_COMMAND_DECL""##,
    )
    .exact_stderr();
    // The option is named as typed, and an option word is refused, not taken
    // for a command to run.
    command_refuses_an_unknown_option: Case::posix("command --bad");
    negation_inverts_the_status: Case::posix(
        r##"! false; echo $?
! true; echo $?"##,
    )
    .exact_stderr();
    unset_removes_a_variable: Case::posix(
        r##"FOO=bar
unset FOO
echo "${FOO-gone}""##,
    )
    .exact_stderr();
    cd_to_the_root_and_back: Case::posix(
        r##"initial=$(pwd)
cd /
pwd
cd "$initial"
[ "$(pwd)" = "$initial" ] && echo back"##,
    )
    .exact_stderr();
    // `cd` takes `-L` and `-P`, alone or grouped, and refuses anything else
    // before it counts operands.
    cd_with_an_unknown_option_fails: Case::posix("cd -q; echo $?");
    cd_accepts_grouped_option_letters: Case::posix("cd -LP /; echo $?");
    // `pwd` takes `-L` and `-P`, alone or grouped, and ignores operands.
    pwd_ignores_operands: Case::posix(
        r##"pwd foo
pwd -- foo
pwd --"##,
    );
    pwd_accepts_grouped_option_letters: Case::posix("pwd -LP");
    // `command` is an ordinary utility name here, so its arguments undergo
    // field splitting; the references disagree on this, and dash is the one
    // POSIX describes.
    command_as_a_function_receives_split_arguments: Case::native(
        r##"value='one two'
command() { printf '<%s>\n' "$@"; }
command export FSH_COMMAND_FN_DECL=$value
printf '%s\n' "${FSH_COMMAND_FN_DECL-unset}""##,
        "<export>\n<FSH_COMMAND_FN_DECL=one>\n<two>\nunset\n",
        0,
    )
    .engines(&[Engine::Posix]);
    // A status above 255 wraps modulo 256, as bash does; dash keeps the
    // wider number.
    return_wraps_its_status_modulo_256: Case::native(
        r##"f() { return 300; }
f
echo $?"##,
        "44\n",
        0,
    )
    .engines(&[Engine::Posix]);

    // POSIX 2.8.1: an error in a special built-in's utility makes a
    // non-interactive shell exit.
    shift_with_a_non_number_ends_the_shell: Case::posix(
        "shift not-a-number; echo after",
    );
    special_builtin_error_ends_the_shell_from_inside_a_function: Case::posix(
        r##"f() { shift not-a-number; echo in; }
f
echo after"##,
    );
    special_builtin_error_ends_the_shell_through_eval: Case::posix(
        "eval 'shift not-a-number'; echo after",
    );
    special_builtin_error_runs_the_exit_trap: Case::posix(
        "trap 'echo bye' EXIT; shift not-a-number; echo after",
    );
    break_with_a_bad_count_ends_the_shell: Case::posix(
        "for i in 1; do break not-a-number; echo after; done; echo end",
    );
    set_with_an_unknown_option_ends_the_shell: Case::posix("set -Z; echo after");
    set_with_an_unknown_named_option_ends_the_shell: Case::posix(
        "set -o nosuchoption; echo after",
    );
    export_with_an_unknown_option_ends_the_shell: Case::posix("export -Z; echo after");
    readonly_with_an_unknown_option_ends_the_shell: Case::posix("readonly -Z; echo after");
    unset_with_an_unknown_option_ends_the_shell: Case::posix("unset -Z; echo after");
    trap_with_an_unknown_option_ends_the_shell: Case::posix("trap -Z; echo after");
    eval_of_a_syntax_error_ends_the_shell: Case::posix("eval 'echo a; if'; echo after");
    // dash exits silently here, so bash --posix alone states the diagnostic.
    exit_with_too_many_operands_ends_the_shell: Case::posix("exit 1 2; echo after")
        .bash_posix_only();
    return_with_a_bad_status_ends_the_shell_from_inside_a_function: Case::posix(
        r##"f() { return not-a-number; echo in; }
f
echo after"##,
    );
    // The references disagree on the status, so bash --posix alone states it.
    unset_of_a_readonly_variable_ends_the_shell: Case::posix(
        "readonly r=1; unset r; echo after",
    )
    .bash_posix_only();
    dot_of_a_missing_file_ends_the_shell: Case::posix(". ./does-not-exist; echo after")
        .bash_posix_only();
    // `command` drops a special built-in's special properties.
    command_keeps_a_special_builtin_error_from_ending_the_shell: Case::posix(
        r##"command shift not-a-number
echo "shift: after"
command set -Z
echo "set: after"
command export -Z
echo "export: after"
command eval 'if'
echo "eval: after""##,
    );
    // A subshell and a pipeline stage are shells of their own: the error ends
    // them, not the shell around them.
    special_builtin_error_ends_only_the_subshell: Case::posix(
        "(shift not-a-number; echo in); echo after",
    );
    special_builtin_error_ends_only_the_pipeline_stage: Case::posix(
        "echo hi | { shift not-a-number; echo in; }; echo after",
    );
    special_builtin_error_ends_only_the_command_substitution: Case::posix(
        r##"echo "[$(shift not-a-number; echo in)]"
echo after"##,
    );
    // Errors of regular built-ins and utilities only set the status.
    regular_builtin_errors_do_not_end_the_shell: Case::posix(
        r##"cd /does-not-exist 2>/dev/null || echo "cd failed"
umask not-an-octal-number 2>/dev/null || echo "umask failed"
unalias not-an-alias 2>/dev/null || echo "unalias failed"
trap 'echo x' NOSUCHSIGNAL 2>/dev/null || echo "trap failed"
echo after"##,
    );
    // bash runs an `ERR` trap where errexit would end the shell; POSIX
    // defines no such condition, and fsh refuses it in both engines rather
    // than accept an action it would never run.
    trap_on_err_is_refused: Case::native("trap 'echo caught' ERR; false; echo \"after $?\"", "after 1\n", 0)
        .engines(&[Engine::Native, Engine::Posix])
        .expect_diagnostic();
    // The references disagree on whether a count past `$#` ends the shell.
    shift_past_the_count_does_not_end_the_shell: Case::posix(
        r##"set -- a
shift 2 2>/dev/null
echo "status: $?"
echo after"##,
    )
    .bash_posix_only();
    // `[[ ]]` evaluates the operands of -eq -ne -lt -le -gt -ge as arithmetic
    // expressions, which `[ ]` and `test` do not.
    extended_test_compares_arithmetic_expressions: Case::posix("[[ 1+1 -eq 2 ]]; echo $?")
        .bash_only();
    extended_test_arithmetic_operators_each_compare_their_values: Case::posix(
        r##"[[ 1+1 -eq 2 ]]; echo "eq $?"
[[ 1+1 -ne 2 ]]; echo "ne $?"
[[ 1+1 -lt 3 ]]; echo "lt $?"
[[ 2+1 -lt 3 ]]; echo "lt false $?"
[[ 3 -le 1+2 ]]; echo "le $?"
[[ 4 -le 1+2 ]]; echo "le false $?"
[[ 2*2 -gt 3 ]]; echo "gt $?"
[[ 2*2 -gt 4 ]]; echo "gt false $?"
[[ 3 -ge 1+2 ]]; echo "ge $?"
[[ 2 -ge 1+2 ]]; echo "ge false $?"
[[ 07 -eq 7 ]]; echo "octal $?"
[[ 0x10 -eq 16 ]]; echo "hex $?"
[[ ' 5 ' -eq 5 ]]; echo "blanks $?""##,
    )
    .bash_only()
    .exact_stderr();
    extended_test_resolves_a_bare_word_as_a_variable: Case::posix(
        r##"x=y
y=3
[[ x -eq 3 ]]; echo "recursive $?"
[[ unsetvar -eq 0 ]]; echo "unset $?"
[[ '' -eq 0 ]]; echo "empty $?"
n=4
[[ n -gt 3 ]]; echo "name $?"
[[ $n -gt 3 ]]; echo "expansion $?""##,
    )
    .bash_only()
    .exact_stderr();
    // A malformed operand fails the one command, as in bash, and the script
    // carries on.
    extended_test_with_a_malformed_operand_fails_the_command: Case::posix(
        r##"[[ 1+ -eq 1 ]] 2>/dev/null
echo "status: $?"
echo after"##,
    )
    .bash_only();
    test_and_bracket_keep_rejecting_expressions: Case::posix(
        r##"[ 1+1 -eq 2 ] 2>/dev/null
echo "bracket: $?"
test 1+1 -eq 2 2>/dev/null
echo "test: $?"
x=3
[ x -eq 3 ] 2>/dev/null
echo "name: $?""##,
    );
    hash_resets_the_command_cache_and_succeeds: Case::posix(
        r##"hash -r
echo "reset: $?"
echo x | hash -r
echo "piped: $?""##,
    )
    .expect_engine(Engine::Posix);
    hash_refuses_an_unknown_option: Case::posix("hash -Q");
    // dash looks only at the first option word, so bash --posix alone states
    // the status of an unknown option after a valid one.
    hash_refuses_an_unknown_option_after_a_valid_one: Case::posix("hash -r -Q")
        .bash_posix_only();
}
