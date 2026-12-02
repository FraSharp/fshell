// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX compatibility scripts copied from the `Case::posix`,
//! `Case::posix_only` and `Case::agent` corpora. Each one is data: the
//! specification parses and lowers it and checks the IR round trip.
//!
//! Scripts whose compatibility case asserts a syntax error have no AST to
//! lower, so they are not in this data.

pub(super) const CORPUS: &[&str] = &[
    // compatibility_posix_programs.rs
    r##"unset baseline_value
printf '%s|%s|%s\n' "${baseline_value:-fallback}" "${baseline_value:=assigned}" "$baseline_value""##,
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
    r##"show_pair() {
    printf '<%s>|<%s>\n' "$1" "$2"
}
show_pair 'left side' right"##,
    // compatibility_posix_programs.rs
    r##"value=$(printf 'first\nsecond\n\n')
printf '<%s>\n' "$value""##,
    // compatibility_posix_programs.rs
    r##"value=report.txt
case $value in
    *.txt) printf 'text file\n' ;;
    *) printf 'other\n' ;;
esac"##,
    // compatibility_posix_programs.rs
    r##"false | true
printf '%s\n' "$?""##,
    // compatibility_posix_programs.rs
    r##"value=world
cat <<EOF
hello $value
EOF"##,
    // compatibility_posix_programs.rs
    r##"printf 'first\n' > baseline-output.txt
printf 'second\n' >> baseline-output.txt
cat baseline-output.txt"##,
    // compatibility_posix_programs.rs
    r##"false && printf 'wrong\n'
true || printf 'wrong\n'
printf 'and-or-ok\n'"##,
    // compatibility_posix_programs.rs
    r##"IFS=:
value=alpha:beta:gamma
set -- $value
printf '<%s>\n' "$@""##,
    // compatibility_posix_programs.rs
    r##"path=src/module/file.c
printf '%s|%s\n' "${path##*/}" "${path%/*}""##,
    // compatibility_posix_programs.rs
    r##"left=7
right=5
printf '%s\n' "$((left * 3 + right))""##,
    // compatibility_posix_programs.rs
    r##"value=outer
(
    value=inner
    printf 'inside=%s\n' "$value"
)
printf 'outside=%s\n' "$value""##,
    // compatibility_posix_programs.rs
    r##"value=expanded
cat <<'EOF'
$value
EOF"##,
    // compatibility_posix_programs.rs
    r##"for n in 1 2 3 4
do
    [ "$n" -eq 2 ] && continue
    [ "$n" -eq 4 ] && break
    printf '%s\n' "$n"
done"##,
    // compatibility_posix_programs.rs
    r##"if ! false; then
    printf 'negation-ok\n'
fi"##,
    // compatibility_posix_programs.rs
    r##"path=hello_world.txt
unset missing
printf '%s|%s|%s|%s|%s|%s\n' "${#path}" "${path#*_}" "${path##*o}" "${path%_*}" "${path%%o*}" "${missing:-fallback}""##,
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
    r##"unset fresh
set_name=yes
printf '%s|%s|%s|%s\n' "${fresh:=assigned}" "$fresh" "${set_name:+alternative}" "${unset_name:+never}"
printf '%s %s %s\n' "$(( (10 + 20) * 3 / 2 ))" "$(( (0xFF & 0x0F) | (1 << 4) ))" "$(( 100 > 50 ? 42 : 0 ))""##,
    // compatibility_posix_programs.rs
    r##"kind() { case $1 in *.rs) echo rust ;; *.py) echo python ;; *) echo unknown ;; esac; }
printf '%s %s %s\n' "$(kind main.rs)" "$(kind tool.py)" "$(kind notes.pdf)""##,
    // compatibility_posix_programs.rs
    r##"text=foo_bar_foo_baz
printf '%s %s\n' "${text/foo/qux}" "${text//foo/qux}""##,
    // compatibility_posix_programs.rs
    r##"values=(one two three)
values+=(four)
printf '%s|%s|%s\n' "${values[1]}" "${#values[@]}" "${values[*]:1:2}"
values[0]=zero
for value in "${values[@]}"
do
    printf '<%s>\n' "$value"
done"##,
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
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
    // compatibility_posix_programs.rs
    r##"X=15
Y=30
RESULT=$(( Z = (X * 2 == Y) ? Y + 10 : 0, Z * 2 ))
printf '%s\n' "$RESULT"
val=$((x = 10, y = 20, x > 5 ? y * 2 : 0))
printf '%s\n' "$val""##,
    // compatibility_posix_programs.rs
    r##"countdown() {
    if [ $1 -gt 0 ]; then
        echo $1
        countdown $(( $1 - 1 ))
    fi
}
countdown 3"##,
    // compatibility_redirection.rs
    "emit --stdout payload > out.txt",
    // compatibility_redirection.rs
    ": > created.txt; if [ -f created.txt ]; then emit --stdout exists; else emit --stdout missing; fi",
    // compatibility_redirection.rs
    "emit --stdout payload > truncated.txt; : > truncated.txt; if [ -s truncated.txt ]; then emit --stdout nonempty; else emit --stdout empty; fi",
    // compatibility_redirection.rs
    "emit --stdout one > f.txt; emit --stdout two >> f.txt",
    // compatibility_redirection.rs
    "emit --stderr err 2> err.txt",
    // compatibility_redirection.rs
    "emit --stderr err 2> /dev/null",
    // compatibility_redirection.rs
    "emit --stdout out > /dev/null",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 2>&1",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e > both.txt 2>&1",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 2>&1 > both2.txt",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 1> out3.txt",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 2>&1 | /usr/bin/sort",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 1>&2",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 1>&2 2>&1",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e 2>&-",
    // compatibility_redirection.rs
    "emit --stderr err",
    // compatibility_redirection.rs
    "emit --stdout o 1>&2",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e &> both3.txt",
    // compatibility_redirection.rs
    "emit --stdout o --stderr e >& both4.txt",
    // compatibility_redirection.rs
    "emit --stdout o 2>& both5.txt",
    // compatibility_redirection.rs
    "cd /definitely-not-a-directory > /dev/null 2>&1; emit --stdout done",
    // compatibility_redirection.rs
    "(emit --stderr e) 2>&1",
    // compatibility_redirection.rs
    "emit --stdout o 3> fd3.txt",
    // compatibility_redirection.rs
    "{ read -r a; read -r b; } < lines.txt; emit --stdout \"$a|$b\"",
    // compatibility_redirection.rs
    "while read -r l; do emit --stdout \"[$l]\"; done < lines.txt",
    // compatibility_redirection.rs
    "printf 'x\\ny\\n' | while read -r l; do emit --stdout \"[$l]\"; done",
    // compatibility_redirection.rs
    "printf '1\\n2\\n' | { read -r a; read -r b; emit --stdout \"$a$b\"; }",
    // compatibility_redirection.rs
    "while read -r l; do emit --stdout \"<$l>\"; done <<EOF\nfirst\nsecond\nEOF",
    // compatibility_redirection.rs
    "{ head -n 1; cat; } <<EOF\na\nb\nc\nEOF",
    // compatibility_redirection.rs
    "exec 3> fd3.txt; emit --stdout via3 >&3; exec 3>&-; cat fd3.txt",
    // compatibility_redirection.rs
    "exec > log.txt; emit --stdout hidden; exec >&2; cat log.txt >&2",
    // compatibility_redirection.rs
    "exec > missing/out\nemit --stdout after\n",
    // compatibility_redirection.rs
    "exec 4< lines.txt; read -r a <&4; read -r b <&4; emit --stdout \"$a/$b\"",
    // compatibility_redirection.rs
    "exec 4< lines.txt; (read -r a <&4; emit --stdout \"sub=$a\"); read -r b <&4; emit --stdout \"parent=$b\"",
    // compatibility_redirection.rs
    "emit --stdout x >&9 || emit --stdout failed; emit --stdout after",
    // compatibility_redirection.rs
    "f() { emit --stdout in-f; } > fout.txt; f; cat fout.txt",
    // compatibility_redirection.rs
    "set -C; : > nc.txt; emit --stdout b > nc.txt || emit --stdout refused; \
         emit --stdout c >| nc.txt; cat nc.txt",
    // compatibility_redirection.rs
    "while :; do echo y; done | head -n 2",
    // compatibility_redirection.rs
    "cat <<A; cat <<B\none\nA\ntwo\nB\n",
    // compatibility_redirection.rs
    "cat <<A && cat <<B\none\nA\ntwo\nB\n",
    // compatibility_redirection.rs
    "cat <<A\n\nx\nA\n",
    // compatibility_redirection.rs
    "true > missing/out | emit --stdout after; emit --stdout \"rc=$?\"",
    // compatibility_redirection.rs
    "emit --stdout x | true > missing/out || emit --stdout failed",
    // compatibility_redirection.rs
    "nosuchcmd_in_the_fixture | emit --stdout after; emit --stdout \"rc=$?\"",
    // compatibility_redirection.rs
    "sh -c 'printf \"from-fifo\\n\" > \"$1\"; i=0; \
         while [ ! -s consumed.txt ] && [ $i -lt 40 ]; do sleep 0.05; i=$((i + 1)); done; \
         cat consumed.txt' _ >(cat > consumed.txt)",
    // compatibility_redirection.rs
    "diff <(printf 'a\\n') <(printf 'a\\n') && emit --stdout same",
    // compatibility_redirection.rs
    r##"cat <<- EOF
	one
		two
	EOF"##,
    // compatibility_redirection.rs
    r##"echo "hello world" > out.txt
res=$(cat out.txt)
printf '%s\n' "$res"
echo line1 > app.txt
echo line2 >> app.txt
cat app.txt
{ echo foo; echo bar; } > grp.txt
cat grp.txt"##,
    // compatibility_redirection.rs
    r##"cat < nonexistent_path_xyz
[ $? -ne 0 ] && echo failed"##,
    // compatibility_redirection.rs
    r##"start=$(pwd)
(
  X=inner
  cd /
  echo "inside subshell" > "$start/sub.out"
)
test -z "$X" && echo x-unset
[ "$(pwd)" = "$start" ] && echo same-dir
cat sub.out"##,
    // compatibility_routing.rs
    "case x in x) echo y;; esac",
    // compatibility_routing.rs
    "until true; do echo never; done; emit --stdout done",
    // compatibility_routing.rs
    "printf 'a\\nb\\n' | while read -r l; do emit --stdout \"[$l]\"; done",
    // compatibility_routing.rs
    "if true\nthen\n  emit --stdout yes\nfi",
    // compatibility_routing.rs
    "echo err >&2; echo out",
    // compatibility_routing.rs
    "exec 3>&1; emit --stdout via3 >&3",
    // compatibility_routing.rs
    "{ echo hi; }",
    // compatibility_routing.rs
    "echo \"$@\"",
    // compatibility_routing.rs
    "echo ~root",
    // compatibility_routing.rs
    "find . -maxdepth 1 -name a.txt -exec argvdump {} +",
    // compatibility_routing.rs
    "find . -maxdepth 1 -name a.txt -exec argvdump {} \\;",
    // compatibility_routing.rs
    "export FSH_ROUTING_PLAIN=1; echo $FSH_ROUTING_PLAIN",
    // compatibility_structured_streams.rs
    "printf '2\\r\\n1\\r\\n' | sort -n",
    // compatibility_structured_streams.rs
    r##"sh -c 'printf "a\377b\n"' | sort | od -An -tx1"##,
    // compatibility_structured_streams.rs
    "printf '%s\\n' 'b 2' 'a 1' | sort -k 2",
    // compatibility_words.rs
    "argvdump 'abc'",
    // compatibility_words.rs
    "argvdump \"abc\"",
    // compatibility_words.rs
    "argvdump '$HOME'",
    // compatibility_words.rs
    "argvdump \"$HOME\"",
    // compatibility_words.rs
    r"argvdump a\ b",
    // compatibility_words.rs
    "argvdump 'say \"hi\"'",
    // compatibility_words.rs
    "argvdump \"it's\"",
    // compatibility_words.rs
    r#"argvdump "say \"hi\"""#,
    // compatibility_words.rs
    r#"argvdump "a\\b""#,
    // compatibility_words.rs
    r#"argvdump "a\$b""#,
    // compatibility_words.rs
    r#"argvdump "a\nb""#,
    // compatibility_words.rs
    r#"argvdump "a\tb""#,
    // compatibility_words.rs
    "argvdump \"a\\\nb\"",
    // compatibility_words.rs
    "argvdump *.rs",
    // compatibility_words.rs
    "argvdump \"$PWD\"/*.rs",
    // compatibility_words.rs
    "argvdump a'*'.txt",
    // compatibility_words.rs
    "argvdump nomatch-*.zz",
    // compatibility_words.rs
    "echo \"[${COLUMNS-unset}][${LINES-unset}]\"",
    // compatibility_words.rs
    "echo [[:alpha:]].txt",
    // compatibility_words.rs
    "echo d*/",
    // compatibility_words.rs
    "BAR='a b'; argvdump foo\"$BAR\"baz",
    // compatibility_words.rs
    "argvdump \"a\"\"b\"",
    // compatibility_words.rs
    "argvdump \"$EMPTY\"",
    // compatibility_words.rs
    "argvdump $EMPTY",
    // compatibility_words.rs
    "argvdump \"\"",
    // compatibility_words.rs
    "argvdump \"$(printf 'a b')\"",
    // compatibility_words.rs
    "argvdump $(printf 'a b')",
    // compatibility_words.rs
    "argvdump \"a `printf b` c\"",
    // compatibility_words.rs
    "X=2; argvdump $(( $(printf 3) + $X * `printf 4` ))",
    // compatibility_words.rs
    "argvdump $((1 + 2))",
    // compatibility_words.rs
    "x=0 y=0; argvdump $((1 || (x+=1))) $((0 && (y+=1))) $((1 ? x : (y+=5))) $x $y",
    // compatibility_words.rs
    "argvdump $((1 || 1 / 0))",
    // compatibility_words.rs
    "argvdump ~",
    // compatibility_words.rs
    "argvdump ~root",
    // compatibility_words.rs
    "BAR='a b'; argvdump $BAR",
    // compatibility_words.rs
    "BAR='a b'; argvdump \"$BAR\"",
    // compatibility_words.rs
    "IFS=:; COLON='one:two:three'; argvdump $COLON",
    // compatibility_words.rs
    "BAR='a b'; argvdump \"x\"$BAR",
    // compatibility_words.rs
    "BAR='a b'; argvdump $BAR\"x\"",
    // compatibility_words.rs
    "argvdump \"$FOO\"",
    // compatibility_words.rs
    "argvdump $FOO",
    // compatibility_words.rs
    "argvdump \"${FOO:-fallback}\"",
    // compatibility_words.rs
    "argvdump \"${NOT_SET_ANYWHERE:-fallback}\"",
    // compatibility_words.rs
    "unset FOO; argvdump \"${FOO:-gone}\"",
    // compatibility_words.rs
    "argvdump \"${INHERITED_DEFAULT:=assigned}\" \"${INHERITED_DEFAULT}\"",
    // compatibility_words.rs
    "argvdump \"$((NUMBER + 1))\"",
    // compatibility_words.rs
    "set -- a b; argvdump \"$@\"",
    // compatibility_words.rs
    "set -- a b; argvdump \"$*\"",
    // compatibility_words.rs
    "set -- a b; argvdump $*",
    // compatibility_words.rs
    "set -- a b; argvdump \"$#\"",
    // compatibility_words.rs
    "set -- a b; argvdump \"pre$@post\"",
    // compatibility_words.rs
    "argvdump a=b c=d",
    // compatibility_words.rs
    "argvdump --include=*.rs",
    // compatibility_words.rs
    "printf '<%s>\\n' x=1",
    // compatibility_words.rs
    "BAR='a b'; argvdump x=$BAR",
    // compatibility_words.rs
    "BAR='a b'; argvdump x=\"$BAR\"",
    // compatibility_words.rs
    "argvdump f=*.rs",
    // compatibility_words.rs
    "TMPV=bar argvdump \"$TMPV\"",
    // compatibility_words.rs
    "TMPV=bar /usr/bin/printenv TMPV",
    // compatibility_words.rs
    "NOTEXP=x; /usr/bin/printenv NOTEXP; emit --stdout \"rc=$?\"",
    // compatibility_words.rs
    "export EXPV=1; EXPV=2; /usr/bin/printenv EXPV",
    // compatibility_words.rs
    "export MARKED; /usr/bin/printenv MARKED; emit --stdout \"rc=$?\"",
    // compatibility_words.rs
    "export MARKED; MARKED=bar; /usr/bin/printenv MARKED",
    // compatibility_words.rs
    "export TMPE=1; TMPE=2 /usr/bin/printenv TMPE; /usr/bin/printenv TMPE",
    // compatibility_words.rs
    "argvdump n=1 > /dev/null; argvdump \"${n:-unset}\"",
    // compatibility_words.rs
    r##": > a.txt
: > b.txt
: > .hidden.txt
set -f
printf '<%s>\n' *.txt
set +f
printf '<%s>\n' *.txt"##,
    // compatibility_words.rs
    r##"EMPTY=
: "${EMPTY?must-not-fail}"
printf 'ran\n'"##,
    // compatibility_words.rs
    r##"( : "${UNSET_NAME?missing}"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'
( : "${UNSET_NAME:?missing}"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'
EMPTY=
( : "${EMPTY:?missing}"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    // compatibility_words.rs
    r##"( echo before; echo ${}; echo after ) 2>/dev/null
printf 'ended\n'"##,
    // compatibility_words.rs
    "echo \"[${!}][${!:-fallback}]\"",
    // compatibility_words.rs
    r##"printf '%s %s %s %s\n' "$(( 2 + 3 * 4 ))" "$(( (2 + 3) * 4 ))" "$(( 100 / 3 ))" "$(( 100 % 3 ))"
printf '%s %s\n' "$(( -7 / 2 ))" "$(( -7 % 3 ))""##,
    // compatibility_words.rs
    r##"printf '%s %s %s %s %s %s\n' "$(( 1 << 8 ))" "$(( 256 >> 4 ))" "$(( 0xFF & 0x0F ))" "$(( 0xF0 | 0x0F ))" "$(( 0xFF ^ 0x0F ))" "$(( ~0 ))""##,
    // compatibility_words.rs
    r##"x=10
printf '%s %s\n' "$(( 1 ? 42 : 99 ))" "$(( 0 ? 42 : 99 ))"
printf '%s %s\n' "$(( x += 5 ))" "$x"
printf '%s %s %s\n' "$(( x -= 3 ))" "$(( x *= 2 ))" "$x""##,
    // compatibility_words.rs
    r##"printf '%s %s\n' "$(( 0x2A ))" "$(( 052 ))""##,
    // compatibility_words.rs
    r##"X=15
Y=30
RESULT=$(( Z = (X * 2 == Y) ? Y + 10 : 0 ))
printf '%s %s\n' "$RESULT" "$Z""##,
    // compatibility_words.rs
    r##"printf '%s %s\n' "$(( 2#101010 ))" "$(( 2 ** 10 ))""##,
    // compatibility_words.rs
    r##"( printf '%s\n' "$((10 / 0))"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'
( printf '%s\n' "$((10 % 0))"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    // compatibility_words.rs
    r##"EXPR='10 / 0'
( printf '%s\n' "$((EXPR + 1))"; printf 'after\n' ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    // compatibility_words.rs
    r##"EXPR='3 * 4'
printf '%s\n' "$((EXPR + 1))""##,
    // compatibility_words.rs
    r##"echo $(echo $(echo deeply $(echo nested)))
echo `echo hello `"##,
    // compatibility_words.rs
    r##"STR="abcdefghij"
echo ${STR:2:4} ${STR:5} ${STR:1+1:2} "${STR: -2}" ${STR:2:-1}"##,
    // compatibility_words.rs
    r##"set -- a b c
( echo ${@:1:-1}; echo after ) 2>/dev/null
[ $? -ne 0 ] && echo failed"##,
];
