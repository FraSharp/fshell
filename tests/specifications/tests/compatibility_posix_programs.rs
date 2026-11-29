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
    // Length, prefix and suffix removal, and a default for an unset name.
    parameter_patterns: Case::posix_only(
        r##"path=hello_world.txt
unset missing
printf '%s|%s|%s|%s|%s|%s\n' "${#path}" "${path#*_}" "${path##*o}" "${path%_*}" "${path%%o*}" "${missing:-fallback}""##,
    )
    .exact_stderr();
    // A subshell's assignments stay in it; a function sees its own
    // positional parameters; `case` takes the first matching pattern.
    scopes_and_dispatch: Case::posix_only(
        r##"value=outer
(value=inner; printf 'inside=%s\n' "$value")
printf 'outside=%s\n' "$value"
greet() { printf 'hello %s %s (%s)\n' "$1" "$2" "$#"; }
greet posix world
fruit=apple
case $fruit in ap*) printf 'match=prefix\n' ;; apple) printf 'match=exact\n' ;; *) printf 'match=none\n' ;; esac
total=0
for i in 1 2 3; do total=$((total + i * 2)); done
printf 'total=%s paren=%s\n' "$total" "$(((total + 0) * 2))""##,
    )
    .exact_stderr();
    // `:=` assigns its default, `:+` substitutes only for a set name, and
    // arithmetic takes hexadecimal, bitwise operators and the conditional.
    defaults_and_arithmetic: Case::posix_only(
        r##"unset fresh
set_name=yes
printf '%s|%s|%s|%s\n' "${fresh:=assigned}" "$fresh" "${set_name:+alternative}" "${unset_name:+never}"
printf '%s %s %s\n' "$(( (10 + 20) * 3 / 2 ))" "$(( (0xFF & 0x0F) | (1 << 4) ))" "$(( 100 > 50 ? 42 : 0 ))""##,
    )
    .exact_stderr();
    // A function's `case` output is what a command substitution captures.
    case_inside_a_substituted_function: Case::posix_only(
        r##"kind() { case $1 in *.rs) echo rust ;; *.py) echo python ;; *) echo unknown ;; esac; }
printf '%s %s %s\n' "$(kind main.rs)" "$(kind tool.py)" "$(kind notes.pdf)""##,
    )
    .exact_stderr();
    // `${name/pattern/text}` is bash's: the first match, or every one with
    // `//`.
    pattern_substitution: Case::posix_only(
        r##"text=foo_bar_foo_baz
printf '%s %s\n' "${text/foo/qux}" "${text//foo/qux}""##,
    )
    .bash_only();
    // Arrays are bash's, not POSIX's: assignment, append, indexing, length,
    // a slice and iteration over every element.
    indexed_arrays: Case::posix_only(
        r##"values=(one two three)
values+=(four)
printf '%s|%s|%s\n' "${values[1]}" "${#values[@]}" "${values[*]:1:2}"
values[0]=zero
for value in "${values[@]}"
do
    printf '<%s>\n' "$value"
done"##,
    )
    .bash_only()
    .exact_stderr();
    // Parameter operators, loops of every kind, field splitting on a custom IFS and
    // the `test` operators in one `set -e` program.
    expansion_loops_and_field_splitting: Case::posix(
        r##"set -e
VAR="production_database_replica"
printf '%s|%s|%s|%s|%s|%s\n' "${VAR#production_}" "${VAR##*_}" "${VAR%_replica}" "${VAR%%_*}" "${#VAR}" "${UNSET_VAR:-fallback}"
X=15
Y=30
RESULT=$(( Z = (X * 2 == Y) ? Y + 10 : 0 ))
printf '%s %s\n' "$RESULT" "$Z"
ACC=0
for i in 1 2 3 4 5; do
    ACC=$((ACC + i))
done
COUNT=5
WHILE_ACC=0
while [ "$COUNT" -gt 0 ]; do
    WHILE_ACC=$((WHILE_ACC + COUNT))
    COUNT=$((COUNT - 1))
done
UNTIL_COUNT=0
until [ "$UNTIL_COUNT" -ge 4 ]; do
    UNTIL_COUNT=$((UNTIL_COUNT + 1))
done
printf '%s %s %s\n' "$ACC" "$WHILE_ACC" "$UNTIL_COUNT"
IFS=":"
DATA="alpha:beta:gamma:delta"
set -- $DATA
printf '<%s>' "$@"
printf ' %s\n' "$#"
unset IFS
test -n "hello"
test ! -z "world"
test 10 -lt 20 -a 20 -gt 10
test 5 -le 5 -a 5 -ge 5
test "abc" != "def"
printf 'tests-ok\n'"##,
    )
    .exact_stderr();
    // Pipelines of standard utilities, a redirected group, here-documents with and
    // without tab stripping, and a subshell's private state.
    pipelines_and_redirects_program: Case::posix(
        r##"res=$(printf "%s\n" 50 10 40 20 30 | sort -n | grep -E '^[1-4]0$' | head -n 3 | tr '\n' ',')
printf '%s\n' "$res"
{
    echo "header_row"
    echo "data_row_1"
    echo "data_row_2"
} > compound_out.txt
printf 'lines=%s\n' "$(wc -l < compound_out.txt | tr -d ' ')"
ITEM="widget"
PRICE="99"
cat << EOF > receipt.txt
item: $ITEM
price: \$$PRICE
EOF
cat receipt.txt
cat <<- EOF > tab_test.txt
	line_one
	line_two
EOF
cat tab_test.txt
PARENT_VAL="unchanged"
(
    PARENT_VAL="modified_in_subshell"
    cd /
    printf '%s %s\n' "$PARENT_VAL" "$(pwd)"
)
printf '%s\n' "$PARENT_VAL"
producer() {
    printf "msg_alpha\n"
    printf "msg_beta\n"
    printf "msg_gamma\n"
}
producer | grep beta"##,
    )
    .exact_stderr();
    // `getopts` over explicit arguments, then files the program writes and runs.
    option_parsing_and_file_tests: Case::posix(
        r##"TARGET="release"
VERBOSE=0
PREFIX="/usr/local"
VERSION="1.0.0"
OPTIND=1
while getopts "t:p:vV:" opt -t debug -p /opt/app -v -V 2.1.0; do
    case "$opt" in
        t) TARGET="$OPTARG" ;;
        p) PREFIX="$OPTARG" ;;
        v) VERBOSE=1 ;;
        V) VERSION="$OPTARG" ;;
        \?) exit 1 ;;
    esac
done
printf '%s %s %s %s\n' "$TARGET" "$PREFIX" "$VERBOSE" "$VERSION"
mkdir -p build/bin build/etc
printf "app_name=%s\nversion=%s\ntarget=%s\nprefix=%s\n" "fshell" "$VERSION" "$TARGET" "$PREFIX" > build/manifest.ini
test -f build/manifest.ini && grep 'version=' build/manifest.ini
grep 'target=' build/manifest.ini
printf "#!/bin/sh\necho 'running %s v%s'\n" "fshell" "$VERSION" > build/bin/stub
chmod +x build/bin/stub
test -x build/bin/stub && printf 'executable\n'
build/bin/stub"##,
    )
    .exact_stderr();
    // A `read` loop splits records on a custom IFS and feeds arithmetic.
    csv_aggregation: Case::posix(
        r##"cat << 'EOF' > servers.csv
srv-web-01,us-east,running,128
srv-web-02,us-west,stopped,64
srv-db-01,us-east,running,512
srv-db-02,eu-central,running,512
srv-cache-01,us-east,running,256
EOF
TOTAL_RAM=0
RUNNING_COUNT=0
while IFS="," read -r name region status ram; do
    if [ "$status" = "running" ]; then
        RUNNING_COUNT=$((RUNNING_COUNT + 1))
        TOTAL_RAM=$((TOTAL_RAM + ram))
    fi
done < servers.csv
printf "SUMMARY_RUNNING=%04d\nSUMMARY_RAM=%d_GB\n" "$RUNNING_COUNT" "$TOTAL_RAM" > report.txt
cat report.txt
grep 'us-east' servers.csv | cut -d',' -f4 | sort -n | tail -n 1"##,
    )
    .exact_stderr();
    // Recursive functions inside command substitutions, IFS-split rows and `case`
    // patterns.
    recursion_and_dispatch: Case::posix(
        r##"factorial() {
    n="$1"
    if [ "$n" -le 1 ]; then
        echo 1
    else
        sub=$((n - 1))
        prev=$(factorial "$sub")
        echo $((n * prev))
    fi
}
fib() {
    n="$1"
    if [ "$n" -le 0 ]; then
        echo 0
    elif [ "$n" -eq 1 ]; then
        echo 1
    else
        f1=$(fib $((n - 1)))
        f2=$(fib $((n - 2)))
        echo $((f1 + f2))
    fi
}
printf '%s %s\n' "$(factorial 5)" "$(fib 6)"
MATRIX="1:2:3|4:5:6|7:8:9"
DIAG_SUM=0
OLD_IFS="$IFS"
IFS="|"
for row in $MATRIX; do
    IFS=":"
    set -- $row
    case "$1" in
        1) DIAG_SUM=$((DIAG_SUM + $1)) ;;
        4) DIAG_SUM=$((DIAG_SUM + $2)) ;;
        7) DIAG_SUM=$((DIAG_SUM + $3)) ;;
    esac
    IFS="|"
done
IFS="$OLD_IFS"
printf 'diag=%s\n' "$DIAG_SUM"
classify_file() {
    path="$1"
    case "$path" in
        *.tar.gz|*.tgz) echo "compressed_archive" ;;
        *.rs|*.c|*.go)  echo "source_code" ;;
        *.json|*.yaml)  echo "config_file" ;;
        *)              echo "unknown" ;;
    esac
}
for f in release.tar.gz main.rs settings.json README.md; do classify_file "$f"; done"##,
    )
    .exact_stderr();
    // The comma operator and chained assignments are bash's: dash rejects them.
    arithmetic_comma_sequences: Case::posix(
        r##"X=15
Y=30
RESULT=$(( Z = (X * 2 == Y) ? Y + 10 : 0, Z * 2 ))
printf '%s\n' "$RESULT"
val=$((x = 10, y = 20, x > 5 ? y * 2 : 0))
printf '%s\n' "$val""##,
    )
    .bash_posix_only()
    .exact_stderr();
    // A function recurses through its own positional parameters.
    recursive_countdown: Case::posix(
        r##"countdown() {
    if [ $1 -gt 0 ]; then
        echo $1
        countdown $(( $1 - 1 ))
    fi
}
countdown 3"##,
    )
    .exact_stderr();
}
