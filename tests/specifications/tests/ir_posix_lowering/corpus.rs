// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! POSIX compatibility scripts copied from the `Case::posix`,
//! `Case::posix_only` and `Case::agent` corpora. Each one is data: the
//! specification parses and lowers it and checks the IR round trip.
//!
//! Scripts whose compatibility case asserts a syntax error have no AST to
//! lower, so they are not in this data.

pub(super) const CORPUS: &[&str] = &[
    // compatibility_agent_commands.rs
    "find . -name '*.rs' -not -path './target/*' | /usr/bin/sort",
    // compatibility_agent_commands.rs
    "argvdump -name '*.rs' -not -path './target/*'",
    // compatibility_agent_commands.rs
    "/usr/bin/grep -rn 'fn a' --include='*.rs' . | /usr/bin/sort",
    // compatibility_agent_commands.rs
    "printf '%s\\n' a b c",
    // compatibility_agent_commands.rs
    "count=$(printf '%s\\n' a b c | /usr/bin/wc -l); emit --stdout \"count=$count\"",
    // compatibility_agent_commands.rs
    "/usr/bin/false; emit --stdout \"rc=$?\"",
    // compatibility_agent_commands.rs
    "count=$(/usr/bin/find . -name '*.rs' -not -path './target/*' | /usr/bin/wc -l); emit --stdout \"files=$count\"",
    // compatibility_agent_commands.rs
    "while read -r line; do emit --stdout \"<$line>\"; done <<EOF\nfirst\nsecond\nEOF",
    // compatibility_agent_commands.rs
    "cat <<< hello",
    // compatibility_agent_commands.rs
    "if [[ -f a.rs ]]; then emit --stdout yes; fi",
    // compatibility_agent_commands.rs
    "cat <(emit --stdout sub)",
    // compatibility_agent_commands.rs
    "[ -f Cargo.toml ] && emit --stdout manifest || emit --stdout absent",
    // compatibility_agent_commands.rs
    r#"cargo fmt
cargo test -p fshell-engine --lib 2>&1 | grep -E "^test result|^error" -A 4 | head -20
echo "=== core ==="
cargo test -p fshell-core --lib 2>&1 | grep -E "^test result"
echo "=== no-run ==="
cargo test --no-run 2>&1 | grep -cE "^error""#,
    // compatibility_agent_commands.rs
    r#"cargo build --bin fsh 2>&1 | tail -3
echo "errors: $(cargo build --bin fsh 2>&1 | grep -cE '^error')"
cargo clippy --all-targets 2>&1 | head -2"#,
    // compatibility_agent_commands.rs
    r#"probe() { local out rc; out=$("$@" 2>/dev/null); rc=$?; out=${out//$'\n'/|}; printf '%-16s rc=%-3s %s\n' "$1" "$rc" "$out"; }
probe emit --stdout one
probe emit --exit 3
probe printf 'a\nb\n'
probe emit --stdout ab"#,
    // compatibility_agent_commands.rs
    r#"fsh --native -c 'emit --stdout inner' | head -1
fsh -c "emit --stdout quoted" 2>&1 | head -1
command -v fsh"#,
    // compatibility_agent_commands.rs
    r#"alias fsh='echo alias'
command -v fsh
command fsh
unalias fsh
fsh() { echo function; }
command -v fsh
command fsh
command -p -v sh >/dev/null && echo found-sh
PATH=/nonexistent command -p sh -c 'printf "default-path\n"'
command -V printf
printf() { echo function; }
command -v printf
printf original
command printf '%s\n' utility
command"#,
    // compatibility_agent_commands.rs
    r#"D=$(mktemp -d)
cp cases.txt "$D/"
if [ -f "$D/cases.txt" ]; then echo "copied"; else echo "missing"; fi
sort "$D/cases.txt" | head -2
rm -rf "$D"
echo "cleaned""#,
    // compatibility_agent_commands.rs
    r#"python3 - <<'PY'
import os
print("files:", len(os.listdir(".")))
PY
echo "exit=$?""#,
    // compatibility_agent_commands.rs
    r#"cat <<'EOF' > note.txt
line one
line two
EOF
wc -l < note.txt
cat note.txt"#,
    // compatibility_agent_commands.rs
    r#"grep -rn "known_failure" docs tests | head -3
grep -c alpha cases.txt
awk '{print $1}' cases.txt | sort | uniq -c | sort -rn | head -3
sed -n '1,2p' cases.txt"#,
    // compatibility_agent_commands.rs
    r#"git log --oneline -8 | head -2
git status --short | grep '^??' | head -5
if git rev-parse --show-toplevel > /dev/null 2>&1; then echo "in a repo"; fi"#,
    // compatibility_agent_commands.rs
    r#"find . -name '*.rs' -not -path './target/*' | sort
find . -maxdepth 1 -name '*.txt' | wc -l"#,
    // compatibility_agent_commands.rs
    r#"misses=0
for f in cases.txt README.md missing.txt; do
  if grep -q alpha "$f" 2>/dev/null; then
    echo "$f: hit"
  else
    misses=$((misses + 1))
    echo "$f: miss"
  fi
done
echo "misses=$misses""#,
    // compatibility_agent_commands.rs
    r#"for f in cases.txt README.md out.bin; do
  case "$f" in
    *.txt) echo "text $f" ;;
    *.md) echo "doc $f" ;;
    *) echo "other $f" ;;
  esac
done"#,
    // compatibility_agent_commands.rs
    r#"while IFS= read -r line; do
  echo "- $line"
done < cases.txt"#,
    // compatibility_agent_commands.rs
    r#"set -e
echo before
false
echo unreachable"#,
    // compatibility_agent_commands.rs
    r#"trap 'echo cleanup' EXIT
echo body"#,
    // compatibility_agent_commands.rs
    r#"( cd dir && basename "$PWD" )
echo "still $(basename "$PWD")"
{ echo one; echo two; } | wc -l"#,
    // compatibility_agent_commands.rs
    r#"nosuchcmd 2>/dev/null; echo "not-found=$?"
false | true; echo "last-stage=$?"
true | false; echo "last-stage=$?"
nosuchcmd 2>/dev/null && echo unexpected
nosuchcmd 2>/dev/null || echo recovered"#,
    // compatibility_agent_commands.rs
    r#"set -o pipefail
false | true; echo "pipefail=$?"
true | false; echo "pipefail=$?"
emit --exit 1 | emit --exit 0; echo "last=$?""#,
    // compatibility_agent_commands.rs
    r#"nosuchcmd 2>/dev/null; echo "silenced=$?"
emit --stdout kept > out.txt 2> err.txt; echo "rc=$?"
cat out.txt
wc -c < err.txt"#,
    // compatibility_agent_commands.rs
    r#"echo "${UNSET_ONE:-fallback}"
echo "${EMPTY:-empty-is-unset-here}"
echo "${UNSET_ONE-default}"
echo "${NUMBER:0:2}"
echo "bar-length=${#BAR}"
echo "nested=$(echo "$(basename "$PWD")" | wc -c)""#,
    // compatibility_agent_commands.rs
    r#"for f in cases.txt README.md docs; do
  if [ ! -f "$f" ]; then
    echo "skip $f"
    continue
  fi
  echo "use $f"
  break
done"#,
    // compatibility_agent_commands.rs
    r#"check() { false; }
check
echo "rc=$?"
check || echo "recovered""#,
    // compatibility_agent_commands.rs
    r#"setup() { local root=dir; echo "root=$root"; }
setup
echo done"#,
    // compatibility_agent_commands.rs
    r#"echo "a $(printf 'b c') d""#,
    // compatibility_agent_commands.rs
    r#"echo a"b"c'd'"#,
    // compatibility_agent_commands.rs
    r#"unset MISSING; echo "[${MISSING:-fallback}]""#,
    // compatibility_agent_commands.rs
    r#"value="a b"; printf '[%s]' $value; echo"#,
    // compatibility_agent_commands.rs
    r#"set -- "a b" c; printf '[%s]' "$@"; echo"#,
    // compatibility_agent_commands.rs
    "echo {a,b}{1,2}",
    // compatibility_agent_commands.rs
    "echo {1..3}",
    // compatibility_agent_commands.rs
    "false; echo $?",
    // compatibility_agent_commands.rs
    r#"x=$(false); echo $?"#,
    // compatibility_agent_commands.rs
    "set -o pipefail; false | true; echo $?",
    // compatibility_agent_commands.rs
    r#"false | true; echo "${PIPESTATUS[0]}${PIPESTATUS[1]}""#,
    // compatibility_agent_commands.rs
    "set -e; false; echo unreachable",
    // compatibility_agent_commands.rs
    r#"let "x = 1 + 2"; echo "$x""#,
    // compatibility_agent_commands.rs
    "type -t sh",
    // compatibility_agent_commands.rs
    "type -p sh",
    // compatibility_agent_commands.rs
    r#"export FOO='a b'; eval "$(export -p | grep 'FOO=')"; echo "$FOO""#,
    // compatibility_agent_commands.rs
    r#"readonly r_one=1; plain=2; readonly -p | grep -c " r_one=""#,
    // compatibility_agent_commands.rs
    r#"readonly r_two=1; plain=2; readonly -p | grep -c " plain=""#,
    // compatibility_agent_commands.rs
    r#"readonly r_three='a b'; readonly -p | grep ' r_three=' | grep -c 'a b'"#,
    // compatibility_agent_commands.rs
    r#"f() { local only_here=1; local; }; f | grep -c "^declare -- only_here=""#,
    // compatibility_agent_commands.rs
    r#"global_one=1; f() { local only_here=2; local; }; f | grep -c "^declare -- global_one=""#,
    // compatibility_agent_commands.rs
    r#"xr=1; readonly xr; declare -p xr | grep -c "^declare -r xr=""#,
    // compatibility_agent_commands.rs
    r#"xe=1; export xe; declare -p xe | grep -c "^declare -x xe=""#,
    // compatibility_agent_commands.rs
    r#"declare -p never_declared 2>/dev/null; echo rc=$?"#,
    // compatibility_agent_commands.rs
    "command -v sh > /dev/null && echo found",
    // compatibility_agent_commands.rs
    r#"eval "value=3"; echo $value"#,
    // compatibility_agent_commands.rs
    ". ./lib.sh; echo \"$LIBVAR\"",
    // compatibility_agent_commands.rs
    "source ./lib.sh; echo \"$LIBVAR\"",
    // compatibility_agent_commands.rs
    "[[ -f a.txt ]] && echo file",
    // compatibility_agent_commands.rs
    "[[ foobar = foo* ]] && echo pattern",
    // compatibility_agent_commands.rs
    r#"[[ abc123 =~ ^[a-z]+[0-9]+$ ]] && echo regex"#,
    // compatibility_agent_commands.rs
    r#"a=(x "y z"); printf '[%s]' "${a[@]}"; echo"#,
    // compatibility_agent_commands.rs
    r#"a=(x y z); echo "${#a[@]}""#,
    // compatibility_agent_commands.rs
    r#"a=(x); a+=(y); echo "${a[1]}""#,
    // compatibility_agent_commands.rs
    r#"for ((i = 0; i < 3; i++)); do printf '%s' "$i"; done; echo"#,
    // compatibility_agent_commands.rs
    r#"for value in a "b c"; do echo "<$value>"; done"#,
    // compatibility_agent_commands.rs
    "case foo in f*) echo match;; esac",
    // compatibility_agent_commands.rs
    r#"f() { echo "$1"; }; f arg"#,
    // compatibility_agent_commands.rs
    r#"f() { local q=1; }; f; echo "${q-unset}""#,
    // compatibility_agent_commands.rs
    r#"printf -v out '%s-%s' a b; echo "$out""#,
    // compatibility_agent_commands.rs
    r#"printf '%q\n' 'a b'"#,
    // compatibility_agent_commands.rs
    r#"echo -e 'a\tb'"#,
    // compatibility_agent_commands.rs
    r#"read -r line < a.txt; echo "$line""#,
    // compatibility_agent_commands.rs
    r#"read -n 2 value <<< "abcdef"; echo "$value""#,
    // compatibility_agent_commands.rs
    r#"read -a fields <<< "a b c"; echo "${#fields[@]}""#,
    // compatibility_agent_commands.rs
    r#"declare -a values=(x y); echo "${#values[@]}""#,
    // compatibility_agent_commands.rs
    r#"declare -i number=1+2; echo "$number""#,
    // compatibility_agent_commands.rs
    r#"readonly value=1; echo "$value""#,
    // compatibility_agent_commands.rs
    "ls -1 | sort",
    // compatibility_agent_commands.rs
    r#"printf 'b\na\n' | sort"#,
    // compatibility_agent_commands.rs
    r#"printf 'foo\nbar\n' | grep -E '^(foo|baz)$'"#,
    // compatibility_agent_commands.rs
    r#"printf 'a:b:c\n' | cut -d: -f2"#,
    // compatibility_agent_commands.rs
    r#"printf 'a,b\n' | tr ',' '\n'"#,
    // compatibility_agent_commands.rs
    r#"echo hello | sed 's/hello/world/'"#,
    // compatibility_agent_commands.rs
    r#"printf 'a 1\nb 2\n' | awk '{print $2, $1}'"#,
    // compatibility_agent_commands.rs
    r#"printf 'a\nb\n' | xargs -n1 echo item"#,
    // compatibility_agent_commands.rs
    r#"printf 'x\n' > out.txt; cat out.txt"#,
    // compatibility_agent_commands.rs
    r#"{ echo out; echo err >&2; } 2>&1 | sed 's/^/p:/' | sort"#,
    // compatibility_agent_commands.rs
    r#"sh -c 'echo o; echo e >&2' 2>&1 | cat"#,
    // compatibility_agent_commands.rs
    r#"sh -c 'echo o; echo e >&2' > both.txt 2>&1; cat both.txt"#,
    // compatibility_agent_commands.rs
    r#"exec sh -c 'exit 5'; echo unreachable"#,
    // compatibility_agent_commands.rs
    r#"trap 'echo bye' EXIT; echo hi"#,
    // compatibility_agent_commands.rs
    "cat <<'EOF'\nhello $HOME\nEOF",
    // compatibility_agent_commands.rs
    "value=$(cat <<EOF\nhi\nEOF\n); echo \"$value\"",
    // compatibility_agent_commands.rs
    r#"python3 -c "import json; print(json.dumps({'a': 1}))""#,
    // compatibility_agent_commands.rs
    "python3 - <<'PY'\nprint('hello')\nPY",
    // compatibility_agent_commands.rs
    r#"perl -e 'print "a" . "b", "\n"'"#,
    // compatibility_agent_commands.rs
    "git init -q .; git status --porcelain | wc -l",
    // compatibility_agent_commands.rs
    r#"G=/tmp/eboot.bin; echo "G=$G""#,
    // compatibility_agent_commands.rs
    r#"p=/usr; p+=":/bin"; echo $p"#,
    // compatibility_agent_commands.rs
    r#"G=/tmp/eboot.bin; (sleep 5 >> base.log 2>&1 & P=$!; kill -9 $P 2>/dev/null; wait $P 2>/dev/null); (SHAD_STORE_RING=1 sleep 5 >> ring.log 2>&1 & P=$!; kill -9 $P 2>/dev/null; wait $P 2>/dev/null); for f in base.log ring.log; do echo "=== $f ==="; C() { sed 's/x/y/g' $f | grep -a -c z; }; echo "lines $(wc -l < $f) | echoes $(C 'Native echo')"; done"#,
    // compatibility_composition.rs
    "emit --stdout a; emit --stdout b",
    // compatibility_composition.rs
    "false && emit --stdout nope",
    // compatibility_composition.rs
    "set -e; f() { false; }; f || emit --stdout caught; emit --stdout after",
    // compatibility_composition.rs
    "set -u; for x in \"$@\"; do emit --stdout $x; done; emit --stdout done",
    // compatibility_composition.rs
    "trap 'emit --stdout caught' USR1; kill -USR1 $$; emit --stdout after",
    // compatibility_composition.rs
    "trap 'emit --stdout caught' USR1; for i in 1 2; do kill -USR1 $$; emit --stdout $i; done",
    // compatibility_composition.rs
    "trap 'true' USR1; false; kill -USR1 $$ || emit --stdout kill-failed; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "trap 'emit --stdout caught; exit 3' TERM; kill -TERM $$; emit --stdout after",
    // compatibility_composition.rs
    "trap '' USR1; kill -USR1 $$; emit --stdout survived",
    // compatibility_composition.rs
    "trap 'emit --stdout caught' USR1; trap - USR1; kill -USR1 $$; emit --stdout after",
    // compatibility_composition.rs
    "kill -USR1 $$; emit --stdout after",
    // compatibility_composition.rs
    "yes data | head -n 3",
    // compatibility_composition.rs
    "emit --stdout bg > /dev/null & case $! in ''|*[!0-9]*) emit --stdout bad ;; *) emit --stdout pid ;; esac; wait",
    // compatibility_composition.rs
    "trap 'emit --stdout top' INT; (trap 'emit --stdout sub' INT); trap",
    // compatibility_composition.rs
    "trap 'emit --stdout t' TERM; trap 'x' INT; trap '' HUP; trap",
    // compatibility_composition.rs
    "true || emit --stdout nope",
    // compatibility_composition.rs
    "false || emit --stdout yes",
    // compatibility_composition.rs
    "emit --exit 7; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "false; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "echo hi; exit 3; echo no",
    // compatibility_composition.rs
    "false; exit; echo no",
    // compatibility_composition.rs
    "exec true | cat; echo alive",
    // compatibility_composition.rs
    "x=$(exec echo captured); echo \"$x\"; echo alive",
    // compatibility_composition.rs
    "printf 'b\\na\\n' | /usr/bin/sort",
    // compatibility_composition.rs
    "emit --exit 3 | emit --exit 7; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "emit --exit 3 | emit --exit 0; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "set -o pipefail; emit --exit 3 | emit --exit 7 | emit --exit 0; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "(emit --stdout sub)",
    // compatibility_composition.rs
    "sh -c 'exit 7' & wait $!; emit --stdout \"rc=$?\"; \
         sh -c 'kill -9 $$' & wait $! 2>/dev/null; emit --stdout \"$(kill -l $?)\"",
    // compatibility_composition.rs
    "ln -s dir link && cd link && emit --stdout \"$(basename \"$(pwd)\") $(basename \"$(pwd -P)\")\"; cd .. && emit --stdout \"$(basename \"$PWD\")\" > /dev/null",
    // compatibility_composition.rs
    "cd dir && cd .. && cd - | sed 's,.*/,,'",
    // compatibility_composition.rs
    "mkdir -p dir/deep && CDPATH=dir && cd deep | sed 's,.*/,,'",
    // compatibility_composition.rs
    "(cd dir && emit --stdout ok); emit --stdout \"pwd=$(basename \"$PWD\")\"",
    // compatibility_composition.rs
    "f() { emit --stdout in; return 3; }; f; emit --stdout \"rc=$?\"",
    // compatibility_composition.rs
    "f() { local x=1; emit --stdout \"$x\"; }; f",
    // compatibility_composition.rs
    "f() { local x=1; }; f; argvdump \"${x-unset}\"",
    // compatibility_composition.rs
    "while read -r line; do emit --stdout \"[$line]\"; done < a.txt",
    // compatibility_composition.rs
    "for f in *.rs; do emit --stdout \"$f\"; done",
    // compatibility_composition.rs
    "case a.rs in *.rs) emit --stdout rust;; esac",
    // compatibility_composition.rs
    "if [ -f a.rs ]; then emit --stdout yes; else emit --stdout no; fi",
    // compatibility_composition.rs
    "sh -c 'printf x' | cat; sh -c 'printf y' | cat | cat; emit --stdout end",
    // compatibility_composition.rs
    "sh -c 'printf hi' 1>&2",
    // compatibility_composition.rs
    "emit --stdout \"P=[$!]\"",
    // compatibility_composition.rs
    "sleep 5 & P=$!; kill -9 $P; emit --stdout \"kill=$?\"; wait $P 2>/dev/null; emit --stdout \"survived $(kill -l $?)\"",
    // compatibility_composition.rs
    "mkfifo gate; (read x < gate; emit --stdout \"job $x\") & emit --stdout shell; echo go > gate; wait",
    // compatibility_composition.rs
    "sleep 1 & jobs > jobs.txt; wait; grep -c 'Running.*sleep 1' jobs.txt",
    // compatibility_composition.rs
    "sleep 1 & disown; jobs; emit --stdout done",
    // compatibility_composition.rs
    "x=outer; (x=inner; emit --stdout \"in=$x\"; exit 3); emit --stdout \"rc=$? out=$x\"",
    // compatibility_composition.rs
    "(emit --stdout a; emit --stdout b) | /usr/bin/sort -r",
    // compatibility_composition.rs
    r##"X=original
{ X=modified; echo brace: $X; }
echo parent: $X"##,
    // compatibility_composition.rs
    r##"VAR=initial
echo hello | { VAR=mutated; }
printf '%s\n' "$VAR""##,
    // compatibility_composition.rs
    r##"res=$(printf "%s\n" apple banana cherry | grep an)
printf '%s\n' "$res"
res=$(printf "%s\n" 30 10 20 | sort -n | head -n 1)
printf '%s\n' "$res"
gen() { echo alpha; echo beta; echo gamma; }
res=$(gen | grep bet)
printf '%s\n' "$res"
res=$({ echo line1; echo line2; } | grep 2)
printf '%s\n' "$res""##,
    // compatibility_composition.rs
    "sh -c 'printf first; sleep 0.05; printf second'",
    // compatibility_composition.rs
    r##"sh -c 'for i in $(seq 1 500); do echo "echo Line $i"; done; echo "echo Pi Installer Mock"; echo "echo Install Node? [Y/n]"' | sh | tail -n 3
sh -c 'for i in $(seq 1 500); do echo "echo Line $i"; done' | sh | grep -c Line"##,
    // compatibility_dispatch.rs
    "argvdump abc",
    // compatibility_dispatch.rs
    "argvdump '*.rs'",
    // compatibility_dispatch.rs
    "argvdump \"*.rs\"",
    // compatibility_dispatch.rs
    "argvdump foo'*'*.rs",
    // compatibility_dispatch.rs
    "argvdump 'a;b|c>d'",
    // compatibility_dispatch.rs
    "argvdump n=1",
    // compatibility_dispatch.rs
    "true; emit --stdout \"rc=$?\"",
    // compatibility_dispatch.rs
    "false; true; emit --stdout \"rc=$?\"",
    // compatibility_dispatch.rs
    "false; emit --stdout \"a=$?\"; emit --stdout \"b=$?\"",
    // compatibility_dispatch.rs
    "false; emit --stdout \"x$?y\"",
    // compatibility_dispatch.rs
    "false; emit --stdout rc=$?",
    // compatibility_dispatch.rs
    "emit --exit 5; emit --stdout \"rc=$?\"",
    // compatibility_dispatch.rs
    "nosuchcmd; emit --stdout \"rc=$?\"",
    // compatibility_dispatch.rs
    "nosuchcmd; emit --stdout \"a=$?\"; emit --stdout \"b=$?\"",
    // compatibility_dispatch.rs
    "nosuchcmd && emit --stdout no",
    // compatibility_dispatch.rs
    "nosuchcmd || emit --stdout recovered",
    // compatibility_dispatch.rs
    "set -e; nosuchcmd; emit --stdout unreachable",
    // compatibility_dispatch.rs
    "emit --stdout \"x=$(nosuchcmd)y\"",
    // compatibility_dispatch.rs
    "nosuchcmd | cat; echo $?",
    // compatibility_dispatch.rs
    "nosuchcmd | emit --exit 0; echo $?",
    // compatibility_dispatch.rs
    "set -o pipefail; emit --exit 1 | emit --exit 0; echo $?",
    // compatibility_dispatch.rs
    "set -o pipefail; emit --exit 0 | emit --exit 1; echo $?",
    // compatibility_dispatch.rs
    "emit --exit 1 | emit --exit 0; echo $?",
    // compatibility_dispatch.rs
    "./notexec; echo \"rc=$?\"",
    // compatibility_dispatch.rs
    "emit --stdout \"x=$(emit --stdout hi)y\"",
    // compatibility_dispatch.rs
    "emit --stdout \"x=$(printf 'a\\nb')y\"",
    // compatibility_dispatch.rs
    "emit --stdout \"x=$(ls > /dev/null)y\"",
    // compatibility_dispatch.rs
    "emit --stdout \"x=$(emit --stdout a; emit --stdout b)y\"",
    // compatibility_dispatch.rs
    "emit --stdout \"x=$(emit --stdout a && emit --stdout b)y\"",
    // compatibility_dispatch.rs
    "echo \"[$(PATH=/tmp)]\"",
    // compatibility_dispatch.rs
    "if [ -f a.rs ]; then emit --stdout yes; fi",
    // compatibility_native_bindings.rs
    "trap 'echo bye' EXIT; echo body",
    // compatibility_posix_builtins.rs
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
    // compatibility_posix_builtins.rs
    r##"OPTIND=1
while getopts ":a:" opt -a; do
  printf '%s:%s\n' "$opt" "$OPTARG"
done"##,
    // compatibility_posix_builtins.rs
    r##"printf 'Name: %s, Age: %d\n' Alice 30
printf '%s-%04d-%x\n' item 42 255
printf '%05d|%x|%o\n' 42 255 8
printf '(%s)' a b c
printf '\n'
printf '%b\n' 'hello\tworld'"##,
    // compatibility_posix_builtins.rs
    r##"[ -n 'nonempty' ]; echo $?
[ -z 'nonempty' ]; echo $?
[ -z '' ]; echo $?
[ 10 -gt 5 ]; echo $?
[ 5 -lt 10 ]; echo $?
[ 'abc' = 'abc' ]; echo $?
[ 'abc' != 'abc' ]; echo $?"##,
    // compatibility_posix_builtins.rs
    r##"test "not-a-number" -eq 0
echo $?"##,
    // compatibility_posix_builtins.rs
    "test -Q x",
    // compatibility_posix_builtins.rs
    "test -Q",
    // compatibility_posix_builtins.rs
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
    // compatibility_posix_builtins.rs
    r##": > older
: > newer
touch -t 200001010000 older
touch -t 202001010000 newer
ln newer hardlink
[[ newer -nt older ]]; echo $?
[[ older -nt newer ]]; echo $?
[[ newer -ef hardlink ]]; echo $?
[[ newer -ef older ]]; echo $?"##,
    // compatibility_posix_builtins.rs
    r##"echo "one two three four" | {
  read -r first second rest
  printf '<%s><%s><%s>\n' "$first" "$second" "$rest"
}"##,
    // compatibility_posix_builtins.rs
    r##"my_dummy_fn() { :; }
type my_dummy_fn | grep -q function && echo function
type echo | grep -q builtin && echo builtin
type if | grep -q keyword && echo keyword"##,
    // compatibility_posix_builtins.rs
    "type -- -t",
    // compatibility_posix_builtins.rs
    r##"alias greet='echo hi'
alias greet >/dev/null
echo $?
unalias greet
alias greet 2>/dev/null
echo $?"##,
    // compatibility_posix_builtins.rs
    "alias -Q",
    // compatibility_posix_builtins.rs
    "alias greet='echo hi'\ngreet there",
    // compatibility_posix_builtins.rs
    r##"alias greet='echo hi'; greet there 2>/dev/null
echo "same line: $?"
greet there"##,
    // compatibility_posix_builtins.rs
    r##"if true; then
  alias late='echo late'
  late inside 2>/dev/null
  echo "inside: $?"
fi
late outside"##,
    // compatibility_posix_builtins.rs
    r##"alias say='echo ' name=world
say name
alias plain='echo'
plain name"##,
    // compatibility_posix_builtins.rs
    "alias one='two' two='echo chained'\none",
    // compatibility_posix_builtins.rs
    "alias echo='echo wrapped'\necho x",
    // compatibility_posix_builtins.rs
    r##"alias cycle_a='cycle_b' cycle_b='cycle_a'
cycle_a 2>/dev/null
echo "status: $?""##,
    // compatibility_posix_builtins.rs
    r##"alias e='echo aliased'
e a
X=1 e b
>/dev/null e hidden
2>/dev/null e c
echo e
for e in e; do echo "$e"; done
case e in e) echo matched;; esac"##,
    // compatibility_posix_builtins.rs
    r##"alias echo='echo aliased'
\echo one
'echo' two
echo three"##,
    // compatibility_posix_builtins.rs
    r##"alias e='echo'
true && e and
false || e or
e pipe | cat
{ e group; }
(e subshell)
echo "$(e substitution)"
if e cond; then e then; fi"##,
    // compatibility_posix_builtins.rs
    "alias e='echo'\ncat <<END\ne body\nEND\ne after",
    // compatibility_posix_builtins.rs
    r##"alias e='echo'
e before
unalias e
e after 2>/dev/null
echo "status: $?""##,
    // compatibility_posix_builtins.rs
    "unalias -Q",
    // compatibility_posix_builtins.rs
    "alias e='echo'\neval 'e via eval'",
    // compatibility_posix_builtins.rs
    r##"alias e='echo'
defined_after() { e substituted; }
f() { e unsubstituted; }
unalias e
defined_after
f 2>/dev/null
echo "status: $?""##,
    // compatibility_posix_builtins.rs
    r##"printf "alias e='echo'\n" > defs
. ./defs
e from the sourced file"##,
    // compatibility_posix_builtins.rs
    r##"alias e='echo'
e background &
wait
(e subshell; e again)"##,
    // compatibility_posix_builtins.rs
    r##"umask 022
umask
umask 077
umask"##,
    // compatibility_posix_builtins.rs
    "umask -Q",
    // compatibility_posix_builtins.rs
    r##"n=$(ulimit -n)
[ "$n" -gt 0 ] && echo positive"##,
    // compatibility_posix_builtins.rs
    r##"set -- a b c d
shift 2
echo $1 $2 $#
shift
echo $1 $#"##,
    // compatibility_posix_builtins.rs
    r##"( set -- a; shift 2 ) 2>/dev/null
[ $? -ne 0 ] && printf 'failed\n'"##,
    // compatibility_posix_builtins.rs
    r##"set -- foo bar baz
echo $1 $2 $3
shift
echo $1 $#"##,
    // compatibility_posix_builtins.rs
    r##"CMD='EVALUATED_VAR=yes'
eval $CMD
echo $EVALUATED_VAR
eval 'X=hello; echo $X'"##,
    // compatibility_posix_builtins.rs
    r##"exit not-a-number"##,
    // compatibility_posix_builtins.rs
    r##"value='one two'
command export FSH_COMMAND_DECL=$value
printf '<%s>\n' "$FSH_COMMAND_DECL""##,
    // compatibility_posix_builtins.rs
    "command --bad",
    // compatibility_posix_builtins.rs
    r##"! false; echo $?
! true; echo $?"##,
    // compatibility_posix_builtins.rs
    r##"FOO=bar
unset FOO
echo "${FOO-gone}""##,
    // compatibility_posix_builtins.rs
    r##"initial=$(pwd)
cd /
pwd
cd "$initial"
[ "$(pwd)" = "$initial" ] && echo back"##,
    // compatibility_posix_builtins.rs
    "cd -q; echo $?",
    // compatibility_posix_builtins.rs
    "cd -LP /; echo $?",
    // compatibility_posix_builtins.rs
    r##"pwd foo
pwd -- foo
pwd --"##,
    // compatibility_posix_builtins.rs
    "pwd -LP",
    // compatibility_posix_builtins.rs
    "shift not-a-number; echo after",
    // compatibility_posix_builtins.rs
    r##"f() { shift not-a-number; echo in; }
f
echo after"##,
    // compatibility_posix_builtins.rs
    "eval 'shift not-a-number'; echo after",
    // compatibility_posix_builtins.rs
    "trap 'echo bye' EXIT; shift not-a-number; echo after",
    // compatibility_posix_builtins.rs
    "for i in 1; do break not-a-number; echo after; done; echo end",
    // compatibility_posix_builtins.rs
    "set -Z; echo after",
    // compatibility_posix_builtins.rs
    "set -o nosuchoption; echo after",
    // compatibility_posix_builtins.rs
    "export -Z; echo after",
    // compatibility_posix_builtins.rs
    "readonly -Z; echo after",
    // compatibility_posix_builtins.rs
    "unset -Z; echo after",
    // compatibility_posix_builtins.rs
    "trap -Z; echo after",
    // compatibility_posix_builtins.rs
    "eval 'echo a; if'; echo after",
    // compatibility_posix_builtins.rs
    "exit 1 2; echo after",
    // compatibility_posix_builtins.rs
    r##"f() { return not-a-number; echo in; }
f
echo after"##,
    // compatibility_posix_builtins.rs
    "readonly r=1; unset r; echo after",
    // compatibility_posix_builtins.rs
    ". ./does-not-exist; echo after",
    // compatibility_posix_builtins.rs
    r##"command shift not-a-number
echo "shift: after"
command set -Z
echo "set: after"
command export -Z
echo "export: after"
command eval 'if'
echo "eval: after""##,
    // compatibility_posix_builtins.rs
    "(shift not-a-number; echo in); echo after",
    // compatibility_posix_builtins.rs
    "echo hi | { shift not-a-number; echo in; }; echo after",
    // compatibility_posix_builtins.rs
    r##"echo "[$(shift not-a-number; echo in)]"
echo after"##,
    // compatibility_posix_builtins.rs
    r##"cd /does-not-exist 2>/dev/null || echo "cd failed"
umask not-an-octal-number 2>/dev/null || echo "umask failed"
unalias not-an-alias 2>/dev/null || echo "unalias failed"
trap 'echo x' NOSUCHSIGNAL 2>/dev/null || echo "trap failed"
echo after"##,
    // compatibility_posix_builtins.rs
    r##"set -- a
shift 2 2>/dev/null
echo "status: $?"
echo after"##,
    // compatibility_posix_builtins.rs
    "[[ 1+1 -eq 2 ]]; echo $?",
    // compatibility_posix_builtins.rs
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
    // compatibility_posix_builtins.rs
    r##"x=y
y=3
[[ x -eq 3 ]]; echo "recursive $?"
[[ unsetvar -eq 0 ]]; echo "unset $?"
[[ '' -eq 0 ]]; echo "empty $?"
n=4
[[ n -gt 3 ]]; echo "name $?"
[[ $n -gt 3 ]]; echo "expansion $?""##,
    // compatibility_posix_builtins.rs
    r##"[[ 1+ -eq 1 ]] 2>/dev/null
echo "status: $?"
echo after"##,
    // compatibility_posix_builtins.rs
    r##"[ 1+1 -eq 2 ] 2>/dev/null
echo "bracket: $?"
test 1+1 -eq 2 2>/dev/null
echo "test: $?"
x=3
[ x -eq 3 ] 2>/dev/null
echo "name: $?""##,
    // compatibility_posix_builtins.rs
    r##"hash -r
echo "reset: $?"
echo x | hash -r
echo "piped: $?""##,
    // compatibility_posix_builtins.rs
    "hash -Q",
    // compatibility_posix_builtins.rs
    "hash -r -Q",
    // compatibility_posix_islands.rs
    ". ./lib.sh; my_fn | cat",
    // compatibility_posix_programs.rs
    r##"set -- 'two words' '' '*'
printf '<%s>\n' "$@""##,
];
