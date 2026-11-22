// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Francesco Duca <f.duca00@gmail.com>

//! Can fsh run the commands coding agents actually produce?
//!
//! The other corpora ask whether one construct is right. This one feeds the
//! real shapes taken from agent sessions — build-and-grep pipelines, probe
//! functions, heredocs, temp-dir workflows, redirection matrices — and judges
//! them the same way: differentially, against the reference shells.
//!
//! Tooling is stubbed. `cargo`, `git`, `python3` and a nested `fsh` are
//! scripts on `PATH` ([`STUBS`]), so a workflow exercises how the shell
//! *drives* a tool while staying instant, offline and inside the fixture.

use fshell_specifications::compatibility::{Case, Engine};
use fshell_specifications::compatibility_cases;

/// Sandbox tools, all of them stubs: instant, offline, deterministic, and unable
/// to touch anything outside the fixture.
const STUBS: &[(&str, &str)] = &[
    (
        "cargo",
        r#"#!/bin/sh
case "${1:-}" in
  fmt) exit 0 ;;
  clippy) echo 'warning: unused import: `std::fmt`' >&2; exit 0 ;;
  build)
    echo '   Compiling fshell-core v0.1.0'
    echo '    Finished `dev` profile [unoptimized] target(s) in 0.01s'
    exit 0 ;;
  test)
    if [ "${2:-}" = "--no-run" ]; then
      echo 'error[E0599]: no method named `take` found in the current scope' >&2
      echo 'warning: `fshell-engine` (lib test) generated 1 warning' >&2
      exit 0
    fi
    echo '   Compiling fshell-engine v0.1.0'
    echo '    Finished `test` profile [unoptimized] target(s) in 0.02s'
    echo 'test result: ok. 203 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out'
    echo ''
    echo 'test result: FAILED. 12 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out'
    echo 'error: test failed, to rerun pass `--lib`' >&2
    exit 101 ;;
  *) echo "cargo: no such command: ${1:-}" >&2; exit 1 ;;
esac
"#,
    ),
    (
        "git",
        r#"#!/bin/sh
case "${1:-}" in
  log)
    echo '99a7924 engine, core, posix, builtins, tests: record command outcomes explicitly'
    echo '335725e posix, engine: run subshells as child processes' ;;
  status) printf '?? src/scratch.rs\n M README.md\n' ;;
  rev-parse) pwd ;;
  *) exit 0 ;;
esac
"#,
    ),
    (
        "python3",
        r#"#!/bin/sh
# Reads its program from stdin, so a heredoc is delivered exactly as it would be.
cat > /dev/null
echo 'analysis: 3 files, 0 problems'
"#,
    ),
    (
        "fsh",
        r#"#!/bin/sh
# Stands in for the shell under test when a workflow shells out to `fsh`: the
# outer shell is the one on trial.
echo 'rc=0 out="ok"'
"#,
    ),
];

/// The checkout a workflow expects to find.
const TREE: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/fshell-core\"]\n",
    ),
    (
        "README.md",
        "# fsh-demo\n\nbuild with cargo test\nknown_failure markers live in docs and tests\n",
    ),
    ("src/main.rs", "fn main() {}\n"),
    ("crates/fshell-core/src/lib.rs", "pub fn core() {}\n"),
    ("tests/pipelines_tests.rs", "// streams\nfn pipeline() {}\n"),
    ("docs/notes.md", "known_failure: native word model\n"),
    ("cases.txt", "alpha one\nalpha two\nbeta one\n"),
];

/// A workload in the POSIX engine's own terms.
///
/// The scripts are POSIX-shaped, which is the point: they are what an agent
/// writes. Whether auto mode picks the POSIX engine for each one is a routing
/// question the routing and dispatch corpora answer, so this one does not
/// restate it.
const fn workload(script: &'static str) -> Case {
    Case::posix_only(script).tree(TREE).stubs(STUBS)
}

compatibility_cases! {
    // --- One-line commands of the shape agents and build scripts emit, on the POSIX
    // frontend.
    find_excluding_target:
        Case::posix_only("find . -name '*.rs' -not -path './target/*' | /usr/bin/sort");
    find_argv_shape: Case::posix_only("argvdump -name '*.rs' -not -path './target/*'");
    grep_recursive_include:
        Case::posix_only("/usr/bin/grep -rn 'fn a' --include='*.rs' . | /usr/bin/sort");
    printf_format_reuse: Case::posix("printf '%s\\n' a b c").expect_engine(Engine::Posix);
    command_substitution_into_argument: Case::posix_only(
        "count=$(printf '%s\\n' a b c | /usr/bin/wc -l); emit --stdout \"count=$count\"",
    );
    exit_status_check: Case::posix_only("/usr/bin/false; emit --stdout \"rc=$?\"");
    scoreboard_style_one_liner: Case::posix_only(
        "count=$(/usr/bin/find . -name '*.rs' -not -path './target/*' | /usr/bin/wc -l); emit --stdout \"files=$count\"",
    );
    heredoc_into_stdin: Case::posix_only(
        "while read -r line; do emit --stdout \"<$line>\"; done <<EOF\nfirst\nsecond\nEOF",
    );
    herestring: Case::posix_only("cat <<< hello")
        // `<<<` is a bash extension: dash rejects it, so bash is the oracle.
        .bash_posix_only();
    extended_test:
        Case::posix_only("if [[ -f a.rs ]]; then emit --stdout yes; fi").bash_posix_only();
    process_substitution: Case::posix("cat <(emit --stdout sub)")
        .bash_only()
        .expect_engine(Engine::Posix);
    conditional_execution:
        Case::posix_only("[ -f Cargo.toml ] && emit --stdout manifest || emit --stdout absent");

    // --- Build-and-inspect pipelines: the most common agent command shape.
    build_and_verify: workload(
        r#"cargo fmt
cargo test -p fshell-engine --lib 2>&1 | grep -E "^test result|^error" -A 4 | head -20
echo "=== core ==="
cargo test -p fshell-core --lib 2>&1 | grep -E "^test result"
echo "=== no-run ==="
cargo test --no-run 2>&1 | grep -cE "^error""#,
    )
    .tree(TREE)
    .stubs(STUBS);
    build_triage: workload(
        r#"cargo build --bin fsh 2>&1 | tail -3
echo "errors: $(cargo build --bin fsh 2>&1 | grep -cE '^error')"
cargo clippy --all-targets 2>&1 | head -2"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    // The agent idiom: a helper that runs a command, keeps its status and
    // flattens the output onto one line. Bash-only by construction (`local`,
    // `${var//…}`), which is exactly how agents write these.
    probe_helper_function: workload(r#"probe() { local out rc; out=$("$@" 2>/dev/null); rc=$?; out=${out//$'\n'/|}; printf '%-16s rc=%-3s %s\n' "$1" "$rc" "$out"; }
probe emit --stdout one
probe emit --exit 3
probe printf 'a\nb\n'
probe emit --stdout ab"#)
    .bash_only()
    .tree(TREE)
    .stubs(STUBS);
    // A shell inside a shell, both of them stubs: what is under test is the
    // quoting and dispatch of the outer one.
    nested_shell_invocation: workload(
        r#"fsh --native -c 'emit --stdout inner' | head -1
fsh -c "emit --stdout quoted" 2>&1 | head -1
command -v fsh"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    command_builtin_semantics: workload(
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
    )
    .tree(TREE)
    .stubs(STUBS);

    // --- Temp directories, heredocs and analysis scripts: the shapes that make
    // agents useful, and the ones that most often assume bash.
    temp_dir_workflow: workload(
        r#"D=$(mktemp -d)
cp cases.txt "$D/"
if [ -f "$D/cases.txt" ]; then echo "copied"; else echo "missing"; fi
sort "$D/cases.txt" | head -2
rm -rf "$D"
echo "cleaned""#,
    )
    .tree(TREE)
    .stubs(STUBS);
    heredoc_analysis: workload(
        r#"python3 - <<'PY'
import os
print("files:", len(os.listdir(".")))
PY
echo "exit=$?""#,
    )
    .tree(TREE)
    .stubs(STUBS);
    heredoc_to_file: workload(
        r#"cat <<'EOF' > note.txt
line one
line two
EOF
wc -l < note.txt
cat note.txt"#,
    )
    .tree(TREE)
    .stubs(STUBS)
    .files(&["note.txt"]);
    search_and_count: workload(
        r#"grep -rn "known_failure" docs tests | head -3
grep -c alpha cases.txt
awk '{print $1}' cases.txt | sort | uniq -c | sort -rn | head -3
sed -n '1,2p' cases.txt"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    history_triage: workload(
        r#"git log --oneline -8 | head -2
git status --short | grep '^??' | head -5
if git rev-parse --show-toplevel > /dev/null 2>&1; then echo "in a repo"; fi"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    find_and_pipe: workload(
        r#"find . -name '*.rs' -not -path './target/*' | sort
find . -maxdepth 1 -name '*.txt' | wc -l"#,
    )
    .tree(TREE)
    .stubs(STUBS);

    // --- Loops with counters, case dispatch, read loops, and the failure handling
    // around them.
    loop_with_counter: workload(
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
    )
    .tree(TREE)
    .stubs(STUBS);
    case_dispatch: workload(
        r#"for f in cases.txt README.md out.bin; do
  case "$f" in
    *.txt) echo "text $f" ;;
    *.md) echo "doc $f" ;;
    *) echo "other $f" ;;
  esac
done"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    read_loop: workload(
        r#"while IFS= read -r line; do
  echo "- $line"
done < cases.txt"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    errexit_stops: workload(
        r#"set -e
echo before
false
echo unreachable"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    trap_cleanup: workload(
        r#"trap 'echo cleanup' EXIT
echo body"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    subshell_scope: workload(
        r#"( cd dir && basename "$PWD" )
echo "still $(basename "$PWD")"
{ echo one; echo two; } | wc -l"#,
    )
    .tree(TREE)
    .stubs(STUBS);

    // --- Status, redirection and expansion: whether a script keeps going after
    // something failed.
    pipeline_status_matrix: workload(
        r#"nosuchcmd 2>/dev/null; echo "not-found=$?"
false | true; echo "last-stage=$?"
true | false; echo "last-stage=$?"
nosuchcmd 2>/dev/null && echo unexpected
nosuchcmd 2>/dev/null || echo recovered"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    pipefail_matrix: workload(
        r#"set -o pipefail
false | true; echo "pipefail=$?"
true | false; echo "pipefail=$?"
emit --exit 1 | emit --exit 0; echo "last=$?""#,
    )
    .bash_only()
    .tree(TREE)
    .stubs(STUBS);
    redirection_matrix: workload(
        r#"nosuchcmd 2>/dev/null; echo "silenced=$?"
emit --stdout kept > out.txt 2> err.txt; echo "rc=$?"
cat out.txt
wc -c < err.txt"#,
    )
    .tree(TREE)
    .stubs(STUBS)
    .files(&["out.txt", "err.txt"]);
    expansion_operators: workload(
        r#"echo "${UNSET_ONE:-fallback}"
echo "${EMPTY:-empty-is-unset-here}"
echo "${UNSET_ONE-default}"
echo "${NUMBER:0:2}"
echo "bar-length=${#BAR}"
echo "nested=$(echo "$(basename "$PWD")" | wc -c)""#,
    )
    .bash_only()
    .tree(TREE)
    .stubs(STUBS);
    break_continue: workload(
        r#"for f in cases.txt README.md docs; do
  if [ ! -f "$f" ]; then
    echo "skip $f"
    continue
  fi
  echo "use $f"
  break
done"#,
    )
    .tree(TREE)
    .stubs(STUBS);
    exit_status_in_function: workload(
        r#"check() { false; }
check
echo "rc=$?"
check || echo "recovered""#,
    )
    .tree(TREE)
    .stubs(STUBS);
    local_in_function: workload(
        r#"setup() { local root=dir; echo "root=$root"; }
setup
echo done"#,
    )
    .tree(TREE)
    .stubs(STUBS);

    // --- Native workflows, judged on the native engine's own terms.
    native_composite_status: Case::native(
        r#"if true { emit --exit 4 }; emit --stdout "rc=$?""#,
        "rc=4\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);
    native_function_status: Case::native(
        r#"fn check() { emit --exit 3 }
check
emit --stdout "rc=$?""#,
        "rc=3\n",
        0,
    )
    .engines(&[Engine::Native, Engine::Auto])
    .expect_engine(Engine::Native);

    // --- Bash-shaped commands as agents send them: auto mode against plain bash,
    // through the engine each must route to.
    quotes_nested_substitution:
        Case::agent(r#"echo "a $(printf 'b c') d""#).expect_engine(Engine::Posix);
    quotes_adjacent: Case::agent(r#"echo a"b"c'd'"#).expect_engine(Engine::Posix);
    expand_unset_default:
        Case::agent(r#"unset MISSING; echo "[${MISSING:-fallback}]""#).expect_engine(Engine::Posix);
    expand_splitting:
        Case::agent(r#"value="a b"; printf '[%s]' $value; echo"#).expect_engine(Engine::Posix);
    expand_positional:
        Case::agent(r#"set -- "a b" c; printf '[%s]' "$@"; echo"#).expect_engine(Engine::Posix);
    expand_brace_alternatives: Case::agent("echo {a,b}{1,2}").expect_engine(Engine::Posix);
    expand_brace_range: Case::agent("echo {1..3}").expect_engine(Engine::Posix);
    status_last_command: Case::agent("false; echo $?").expect_engine(Engine::Posix);
    status_substitution_assignment:
        Case::agent(r#"x=$(false); echo $?"#).expect_engine(Engine::Posix);
    status_pipefail:
        Case::agent("set -o pipefail; false | true; echo $?").expect_engine(Engine::Posix);
    status_pipestatus: Case::agent(r#"false | true; echo "${PIPESTATUS[0]}${PIPESTATUS[1]}""#)
        .expect_engine(Engine::Posix);
    status_errexit: Case::agent("set -e; false; echo unreachable").expect_engine(Engine::Posix);
    let_quoted_arithmetic:
        Case::agent(r#"let "x = 1 + 2"; echo "$x""#).expect_engine(Engine::Posix);
    type_short_file: Case::agent("type -t sh").expect_engine(Engine::Posix);
    type_path: Case::agent("type -p sh").expect_engine(Engine::Posix);
    export_print:
        Case::agent(r#"export FOO='a b'; eval "$(export -p | grep 'FOO=')"; echo "$FOO""#)
            .expect_engine(Engine::Posix);
    readonly_print_lists_readonly_variables:
        Case::agent(r#"readonly r_one=1; plain=2; readonly -p | grep -c " r_one=""#)
            .expect_engine(Engine::Posix);
    readonly_print_skips_plain_variables:
        Case::agent(r#"readonly r_two=1; plain=2; readonly -p | grep -c " plain=""#)
            .expect_engine(Engine::Posix);
    readonly_print_keeps_the_value:
        Case::agent(r#"readonly r_three='a b'; readonly -p | grep ' r_three=' | grep -c 'a b'"#)
            .expect_engine(Engine::Posix);
    local_print_lists_the_current_frame:
        Case::agent(r#"f() { local only_here=1; local; }; f | grep -c "^declare -- only_here=""#)
            .expect_engine(Engine::Posix);
    local_print_leaves_globals_out:
        Case::agent(r#"global_one=1; f() { local only_here=2; local; }; f | grep -c "^declare -- global_one=""#)
            .expect_engine(Engine::Posix);
    declare_print_keeps_readonly:
        Case::agent(r#"xr=1; readonly xr; declare -p xr | grep -c "^declare -r xr=""#)
            .expect_engine(Engine::Posix);
    declare_print_keeps_exported:
        Case::agent(r#"xe=1; export xe; declare -p xe | grep -c "^declare -x xe=""#)
            .expect_engine(Engine::Posix);
    declare_print_missing_is_a_failure:
        Case::agent(r#"declare -p never_declared 2>/dev/null; echo rc=$?"#)
            .expect_engine(Engine::Posix);
    command_v: Case::agent("command -v sh > /dev/null && echo found").expect_engine(Engine::Posix);
    eval: Case::agent(r#"eval "value=3"; echo $value"#).expect_engine(Engine::Posix);
    source_dot: Case::agent(". ./lib.sh; echo \"$LIBVAR\"")
        .tree(&[("lib.sh", "LIBVAR=fromlib\n")])
        .expect_engine(Engine::Posix);
    source_command: Case::agent("source ./lib.sh; echo \"$LIBVAR\"")
        .tree(&[("lib.sh", "LIBVAR=fromlib\n")])
        .expect_engine(Engine::Posix);
    test_file: Case::agent("[[ -f a.txt ]] && echo file")
        .tree(&[("a.txt", "a\n")])
        .expect_engine(Engine::Posix);
    test_pattern: Case::agent("[[ foobar = foo* ]] && echo pattern").expect_engine(Engine::Posix);
    test_regex:
        Case::agent(r#"[[ abc123 =~ ^[a-z]+[0-9]+$ ]] && echo regex"#).expect_engine(Engine::Posix);
    arrays_all_indices:
        Case::agent(r#"a=(x "y z"); printf '[%s]' "${a[@]}"; echo"#).expect_engine(Engine::Posix);
    arrays_length: Case::agent(r#"a=(x y z); echo "${#a[@]}""#).expect_engine(Engine::Posix);
    arrays_append: Case::agent(r#"a=(x); a+=(y); echo "${a[1]}""#).expect_engine(Engine::Posix);
    loops_c_style: Case::agent(r#"for ((i = 0; i < 3; i++)); do printf '%s' "$i"; done; echo"#)
        .expect_engine(Engine::Posix);
    loops_words: Case::agent(r#"for value in a "b c"; do echo "<$value>"; done"#)
        .expect_engine(Engine::Posix);
    case: Case::agent("case foo in f*) echo match;; esac").expect_engine(Engine::Posix);
    function: Case::agent(r#"f() { echo "$1"; }; f arg"#).expect_engine(Engine::Posix);
    local_scope:
        Case::agent(r#"f() { local q=1; }; f; echo "${q-unset}""#).expect_engine(Engine::Posix);
    printf_variable:
        Case::agent(r#"printf -v out '%s-%s' a b; echo "$out""#).expect_engine(Engine::Posix);
    printf_quote: Case::agent(r#"printf '%q\n' 'a b'"#).expect_engine(Engine::Posix);
    echo_escapes: Case::agent(r#"echo -e 'a\tb'"#).expect_engine(Engine::Posix);
    read_line: Case::agent(r#"read -r line < a.txt; echo "$line""#)
        .tree(&[("a.txt", "first line\nsecond\n")])
        .expect_engine(Engine::Posix);
    read_chars:
        Case::agent(r#"read -n 2 value <<< "abcdef"; echo "$value""#).expect_engine(Engine::Posix);
    read_array: Case::agent(r#"read -a fields <<< "a b c"; echo "${#fields[@]}""#)
        .expect_engine(Engine::Posix);
    declare_array: Case::agent(r#"declare -a values=(x y); echo "${#values[@]}""#)
        .expect_engine(Engine::Posix);
    declare_integer:
        Case::agent(r#"declare -i number=1+2; echo "$number""#).expect_engine(Engine::Posix);
    readonly: Case::agent(r#"readonly value=1; echo "$value""#).expect_engine(Engine::Posix);
    external_ls: Case::agent("ls -1 | sort")
        .tree(&[("a.txt", ""), ("b.txt", ""), ("dir/x", "")])
        .expect_engine(Engine::Posix);
    external_sort: Case::agent(r#"printf 'b\na\n' | sort"#).expect_engine(Engine::Posix);
    external_grep:
        Case::agent(r#"printf 'foo\nbar\n' | grep -E '^(foo|baz)$'"#).expect_engine(Engine::Posix);
    external_cut: Case::agent(r#"printf 'a:b:c\n' | cut -d: -f2"#).expect_engine(Engine::Posix);
    external_tr: Case::agent(r#"printf 'a,b\n' | tr ',' '\n'"#).expect_engine(Engine::Posix);
    external_sed: Case::agent(r#"echo hello | sed 's/hello/world/'"#).expect_engine(Engine::Posix);
    external_awk:
        Case::agent(r#"printf 'a 1\nb 2\n' | awk '{print $2, $1}'"#).expect_engine(Engine::Posix);
    external_xargs:
        Case::agent(r#"printf 'a\nb\n' | xargs -n1 echo item"#).expect_engine(Engine::Posix);
    redirect_file:
        Case::agent(r#"printf 'x\n' > out.txt; cat out.txt"#).expect_engine(Engine::Posix);
    redirect_merge: Case::agent(r#"{ echo out; echo err >&2; } 2>&1 | sed 's/^/p:/' | sort"#)
        .expect_engine(Engine::Posix);
    redirect_merge_external:
        Case::agent(r#"sh -c 'echo o; echo e >&2' 2>&1 | cat"#).expect_engine(Engine::Posix);
    redirect_both: Case::agent(r#"sh -c 'echo o; echo e >&2' > both.txt 2>&1; cat both.txt"#)
        .expect_engine(Engine::Posix);
    exec_status:
        Case::agent(r#"exec sh -c 'exit 5'; echo unreachable"#).expect_engine(Engine::Posix);
    trap_exit: Case::agent(r#"trap 'echo bye' EXIT; echo hi"#).expect_engine(Engine::Posix);
    heredoc_literal: Case::agent("cat <<'EOF'\nhello $HOME\nEOF").expect_engine(Engine::Posix);
    heredoc_assignment:
        Case::agent("value=$(cat <<EOF\nhi\nEOF\n); echo \"$value\"").expect_engine(Engine::Posix);
    python_json: Case::agent(r#"python3 -c "import json; print(json.dumps({'a': 1}))""#)
        .expect_engine(Engine::Posix);
    python_heredoc:
        Case::agent("python3 - <<'PY'\nprint('hello')\nPY").expect_engine(Engine::Posix);
    perl_expression: Case::agent(r#"perl -e 'print "a" . "b", "\n"'"#).expect_engine(Engine::Posix);
    // `git` is a native builtin: a line that names it is native, and the
    // subcommand it declines still reaches the git on PATH.
    git_status: Case::agent("git init -q .; git status --porcelain | wc -l")
        .expect_engine(Engine::Native)
        .stubs(STUBS);
    // A bare assignment declares the variable as bash does, and a script's
    // stderr stays its own: no interactive nudge toward `let`.
    bare_assignment_declares_a_variable:
        Case::agent(r#"G=/tmp/eboot.bin; echo "G=$G""#).exact_stderr();
    append_assignment_to_an_undeclared_variable:
        Case::agent(r#"p=/usr; p+=":/bin"; echo $p"#).exact_stderr();
    // Background a probe, kill it, then count matches per log in a loop of
    // function calls: a shape seen verbatim in an agent session.
    killed_probe_then_counting_loop: Case::agent(
        r#"G=/tmp/eboot.bin; (sleep 5 >> base.log 2>&1 & P=$!; kill -9 $P 2>/dev/null; wait $P 2>/dev/null); (SHAD_STORE_RING=1 sleep 5 >> ring.log 2>&1 & P=$!; kill -9 $P 2>/dev/null; wait $P 2>/dev/null); for f in base.log ring.log; do echo "=== $f ==="; C() { sed 's/x/y/g' $f | grep -a -c z; }; echo "lines $(wc -l < $f) | echoes $(C 'Native echo')"; done"#
    )
    .tree(&[("base.log", "x\nz\n"), ("ring.log", "")]);
}
