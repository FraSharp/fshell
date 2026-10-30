//! Default-mode compatibility against bash for the commands coding agents emit.
//!
//! Every case must route through the shell engine, match bash's stdout and exit
//! status, and leave stderr empty when bash did. A known failure is strict: if it
//! starts matching, the suite fails until the marker is removed.

use fshell_specifications::shell_executable;
use fshell_test_support::fixture::ShellFixture;
use std::io;
use std::path::Path;

struct Case {
    id: &'static str,
    script: &'static str,
    files: &'static [(&'static str, &'static [u8])],
    known_failure: Option<&'static str>,
}

const CASES: &[Case] = &[
    Case {
        id: "quotes/nested-substitution",
        script: r#"echo "a $(printf 'b c') d""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "quotes/adjacent",
        script: r#"echo a"b"c'd'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "expand/unset-default",
        script: r#"unset MISSING; echo "[${MISSING:-fallback}]""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "expand/splitting",
        script: r#"value="a b"; printf '[%s]' $value; echo"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "expand/positional",
        script: r#"set -- "a b" c; printf '[%s]' "$@"; echo"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "expand/brace-alternatives",
        script: "echo {a,b}{1,2}",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "expand/brace-range",
        script: "echo {1..3}",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "status/last-command",
        script: "false; echo $?",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "status/substitution-assignment",
        script: r#"x=$(false); echo $?"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "status/pipefail",
        script: "set -o pipefail; false | true; echo $?",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "status/pipestatus",
        script: r#"false | true; echo "${PIPESTATUS[0]}${PIPESTATUS[1]}""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "status/errexit",
        script: "set -e; false; echo unreachable",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "let/quoted-arithmetic",
        script: r#"let "x = 1 + 2"; echo "$x""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "type/short-file",
        script: "type -t sh",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "type/path",
        script: "type -p sh",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "export/print",
        script: r#"export FOO=bar; export -p | grep "FOO=""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "command-v",
        script: "command -v sh > /dev/null && echo found",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "eval",
        script: r#"eval "value=3"; echo $value"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "source-dot",
        script: ". ./lib.sh; echo \"$LIBVAR\"",
        files: &[("work/lib.sh", b"LIBVAR=fromlib\n")],
        known_failure: None,
    },
    Case {
        id: "source-command",
        script: "source ./lib.sh; echo \"$LIBVAR\"",
        files: &[("work/lib.sh", b"LIBVAR=fromlib\n")],
        known_failure: None,
    },
    Case {
        id: "test-file",
        script: "[[ -f a.txt ]] && echo file",
        files: &[("work/a.txt", b"a\n")],
        known_failure: None,
    },
    Case {
        id: "test-pattern",
        script: "[[ foobar = foo* ]] && echo pattern",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "test-regex",
        script: r#"[[ abc123 =~ ^[a-z]+[0-9]+$ ]] && echo regex"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "arrays/all-indices",
        script: r#"a=(x "y z"); printf '[%s]' "${a[@]}"; echo"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "arrays/length",
        script: r#"a=(x y z); echo "${#a[@]}""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "arrays/append",
        script: r#"a=(x); a+=(y); echo "${a[1]}""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "loops/c-style",
        script: r#"for ((i = 0; i < 3; i++)); do printf '%s' "$i"; done; echo"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "loops/words",
        script: r#"for value in a "b c"; do echo "<$value>"; done"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "case",
        script: "case foo in f*) echo match;; esac",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "function",
        script: r#"f() { echo "$1"; }; f arg"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "local-scope",
        script: r#"f() { local q=1; }; f; echo "${q-unset}""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "printf/format-reuse",
        script: r#"printf '%s\n' a b c"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "printf/variable",
        script: r#"printf -v out '%s-%s' a b; echo "$out""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "printf/quote",
        script: r#"printf '%q\n' 'a b'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "echo/escapes",
        script: r#"echo -e 'a\tb'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "read/line",
        script: r#"read -r line < a.txt; echo "$line""#,
        files: &[("work/a.txt", b"first line\nsecond\n")],
        known_failure: None,
    },
    Case {
        id: "read/chars",
        script: r#"read -n 2 value <<< "abcdef"; echo "$value""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "read/array",
        script: r#"read -a fields <<< "a b c"; echo "${#fields[@]}""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "declare/array",
        script: r#"declare -a values=(x y); echo "${#values[@]}""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "declare/integer",
        script: r#"declare -i number=1+2; echo "$number""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "readonly",
        script: r#"readonly value=1; echo "$value""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/ls",
        script: "ls -1 | sort",
        files: &[
            ("work/a.txt", b""),
            ("work/b.txt", b""),
            ("work/dir/x", b""),
        ],
        known_failure: None,
    },
    Case {
        id: "external/sort",
        script: r#"printf 'b\na\n' | sort"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/grep",
        script: r#"printf 'foo\nbar\n' | grep -E '^(foo|baz)$'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/cut",
        script: r#"printf 'a:b:c\n' | cut -d: -f2"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/tr",
        script: r#"printf 'a,b\n' | tr ',' '\n'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/sed",
        script: r#"echo hello | sed 's/hello/world/'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/awk",
        script: r#"printf 'a 1\nb 2\n' | awk '{print $2, $1}'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "external/xargs",
        script: r#"printf 'a\nb\n' | xargs -n1 echo item"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "redirect/file",
        script: r#"printf 'x\n' > out.txt; cat out.txt"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "redirect/merge",
        script: r#"{ echo out; echo err >&2; } 2>&1 | sed 's/^/p:/' | sort"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "redirect/merge-external",
        script: r#"sh -c 'echo o; echo e >&2' 2>&1 | cat"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "redirect/both",
        script: r#"sh -c 'echo o; echo e >&2' > both.txt 2>&1; cat both.txt"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "exec/status",
        script: r#"exec sh -c 'exit 5'; echo unreachable"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "trap/exit",
        script: r#"trap 'echo bye' EXIT; echo hi"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "heredoc/literal",
        script: "cat <<'EOF'\nhello $HOME\nEOF",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "heredoc/assignment",
        script: "value=$(cat <<EOF\nhi\nEOF\n); echo \"$value\"",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "python/json",
        script: r#"python3 -c "import json; print(json.dumps({'a': 1}))""#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "python/heredoc",
        script: "python3 - <<'PY'\nprint('hello')\nPY",
        files: &[],
        known_failure: None,
    },
    Case {
        id: "perl/expression",
        script: r#"perl -e 'print "a" . "b", "\n"'"#,
        files: &[],
        known_failure: None,
    },
    Case {
        id: "git/status",
        script: "git init -q .; git status --porcelain | wc -l",
        files: &[],
        known_failure: None,
    },
];

#[test]
fn agent_commands_match_bash_in_auto_mode() -> io::Result<()> {
    let executable = shell_executable()?;
    let mut failures = Vec::new();
    let mut known = 0usize;

    for case in CASES {
        let fixture = ShellFixture::new()?;
        for (path, bytes) in case.files {
            fixture.create_file(path, bytes)?;
        }
        let trace = fixture.temporary().join("routing");
        let fsh = fixture
            .command(&executable)
            .env("FSH_ENGINE_TRACE", &trace)
            .args(["--no-color", "--no-dym", "-c", case.script])
            .run()
            .map_err(|error| io::Error::other(format!("{} fsh run failed: {error}", case.id)))?;
        let bash = fixture
            .command(Path::new("/bin/bash"))
            .args(["-c", case.script])
            .run()
            .map_err(|error| io::Error::other(format!("{} bash run failed: {error}", case.id)))?;
        let routing = std::fs::read_to_string(&trace).unwrap_or_default();

        let output_matches =
            fsh.status.code() == bash.status.code() && fsh.capture.stdout == bash.capture.stdout;
        let stderr_ok = !bash.capture.stderr.is_empty() || fsh.capture.stderr.is_empty();
        let routing_ok = routing.contains("engine=posix") && !routing.contains("engine=native");
        let matches = output_matches && stderr_ok && routing_ok;

        match (matches, case.known_failure) {
            (true, Some(reason)) => failures.push(format!(
                "{} now matches bash; remove known failure {reason:?}",
                case.id
            )),
            (false, Some(_)) => known += 1,
            (false, None) => failures.push(format!(
                "{} differs from bash\n  script: {:?}\n  fsh:    exit {:?} stdout {:?} stderr {:?}\n  bash:   exit {:?} stdout {:?} stderr {:?}\n  route:  {routing}",
                case.id,
                case.script,
                fsh.status.code(),
                String::from_utf8_lossy(&fsh.capture.stdout),
                String::from_utf8_lossy(&fsh.capture.stderr),
                bash.status.code(),
                String::from_utf8_lossy(&bash.capture.stdout),
                String::from_utf8_lossy(&bash.capture.stderr),
            )),
            (true, None) => {}
        }
        fixture.close()?;
    }

    assert!(
        failures.is_empty(),
        "{} case(s) failed ({} known):\n\n{}",
        failures.len(),
        known,
        failures.join("\n\n")
    );
    Ok(())
}
