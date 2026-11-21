// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX utilities and special built-ins observed through the shell:
//! `getopts`, `printf`, `test`, `read`, `type`, `alias`, `umask`, `ulimit`,
//! `shift`, `set`, `eval`, `exit`, `return`, `command`, `unset` and `cd`.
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
    umask_reports_what_was_set: Case::posix(
        r##"umask 022
umask
umask 077
umask"##,
    )
    .exact_stderr();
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
}
