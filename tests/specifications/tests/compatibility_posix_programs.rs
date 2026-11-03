// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Small complete POSIX programs, each combining several features, on the
//! POSIX frontend.
//!
//! Every reference shell runs these silently, so standard error is compared
//! exactly: a leaked fsh diagnostic fails the case.

use fshell_specifications::compatibility::Case;
use fshell_specifications::compatibility_cases;

compatibility_cases! {
    quoting: Case::posix_only(
        r##"set -- 'two words' '' '*'
printf '<%s>\n' "$@""##,
    )
    .exact_stderr();
    parameter_expansion: Case::posix_only(r##"unset baseline_value
printf '%s|%s|%s\n' "${baseline_value:-fallback}" "${baseline_value:=assigned}" "$baseline_value""##)
    .exact_stderr();
    control_flow: Case::posix_only(
        r##"sum=0
for n in 1 2 3 4
do
    sum=$((sum + n))
done
if [ "$sum" -eq 10 ]; then
    printf 'sum=%s\n' "$sum"
else
    exit 1
fi"##,
    )
    .exact_stderr();
    functions_and_positionals: Case::posix_only(
        r##"show_pair() {
    printf '<%s>|<%s>\n' "$1" "$2"
}
show_pair 'left side' right"##,
    )
    .exact_stderr();
    command_substitution: Case::posix_only(
        r##"value=$(printf 'first\nsecond\n\n')
printf '<%s>\n' "$value""##,
    )
    .exact_stderr();
    case_pattern: Case::posix_only(
        r##"value=report.txt
case $value in
    *.txt) printf 'text file\n' ;;
    *) printf 'other\n' ;;
esac"##,
    )
    .exact_stderr();
    pipeline_status: Case::posix_only(
        r##"false | true
printf '%s\n' "$?""##,
    )
    .exact_stderr();
    heredoc: Case::posix_only(
        r##"value=world
cat <<EOF
hello $value
EOF"##,
    )
    .exact_stderr();
    redirection: Case::posix_only(
        r##"printf 'first\n' > baseline-output.txt
printf 'second\n' >> baseline-output.txt
cat baseline-output.txt"##,
    )
    .exact_stderr();
    and_or: Case::posix_only(
        r##"false && printf 'wrong\n'
true || printf 'wrong\n'
printf 'and-or-ok\n'"##,
    )
    .exact_stderr();
    ifs_field_splitting: Case::posix_only(
        r##"IFS=:
value=alpha:beta:gamma
set -- $value
printf '<%s>\n' "$@""##,
    )
    .exact_stderr();
    pathname_expansion: Case::posix_only(
        // The fixture resets before every invocation, so only the files this
        // script creates are present — stronger isolation than the legacy
        // suite's single shared working directory, which coupled cases.
        r##": > baseline-a.glob
: > baseline-b.glob
: > baseline-c.txt
set -- baseline-*.glob
printf '<%s>\n' "$@""##,
    )
    .exact_stderr();
    parameter_pattern_removal: Case::posix_only(
        r##"path=src/module/file.c
printf '%s|%s\n' "${path##*/}" "${path%/*}""##,
    )
    .exact_stderr();
    arithmetic_expansion: Case::posix_only(
        r##"left=7
right=5
printf '%s\n' "$((left * 3 + right))""##,
    )
    .exact_stderr();
    subshell_isolation: Case::posix_only(
        r##"value=outer
(
    value=inner
    printf 'inside=%s\n' "$value"
)
printf 'outside=%s\n' "$value""##,
    )
    .exact_stderr();
    quoted_heredoc: Case::posix_only(
        r##"value=expanded
cat <<'EOF'
$value
EOF"##,
    )
    .exact_stderr();
    break_continue: Case::posix_only(
        r##"for n in 1 2 3 4
do
    [ "$n" -eq 2 ] && continue
    [ "$n" -eq 4 ] && break
    printf '%s\n' "$n"
done"##,
    )
    .exact_stderr();
    negated_command: Case::posix_only(
        r##"if ! false; then
    printf 'negation-ok\n'
fi"##,
    )
    .exact_stderr();
    assignment_no_globbing: Case::posix_only(
        // A glob metacharacter in an assignment value must stay literal:
        // this is the historical regression the legacy suite documented.
        r##": > baseline-a.glob
: > baseline-b.glob
value=baseline-*.glob
printf '<%s>\n' "$value""##,
    )
    .exact_stderr();
}
