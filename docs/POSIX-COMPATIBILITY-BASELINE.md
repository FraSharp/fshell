# POSIX compatibility baseline

Shell compatibility is measured differentially by the compatibility corpus in the specification
package: `tests/specifications/tests/compatibility_*.rs`, with the harness in
`tests/specifications/src/compatibility/`. A case is a script, the engines it runs in, and an
oracle. For POSIX cases the oracle is `bash --posix` **and** `dash`, which must agree before fshell
is judged; their shared stdout, exit status, captured files and stderr (presence by default, bytes
when a case asks) are what every engine must reproduce.

Run it from the repository root:

```sh
cargo run -p fshell-test-runner -- --suite executable --filter 'test(compatibility_)'
```

The runner builds `fsh` and the `argvdump`/`emit` instruments, resolves `bash` (5.3 or newer) and
`dash` from `PATH`, and hands them to the specifications as absolute paths, together with the
reference utilities (`ls`, `du`, `git`) the differential specifications in
`tests/specifications/tests/utility_differential.rs` compare the shell's stand-ins with. Nothing is
skipped: a missing reference shell or utility fails the run before anything is built, and so does an
`ls` that is a symlink to `fsh`, the shim the interactive shell deploys.

## Rules the harness enforces

- **Expectations are derived from the reference shells at run time**, never from committed golden
  files that could drift from what `dash` and `bash --posix` actually do.
- **Reference disagreement fails the case.** It means the case observes something POSIX leaves
  unspecified (an exact failure status, a job-death notice), so it is rewritten to observe only
  what POSIX defines — `cmd || emit --stdout failed` instead of `echo "rc=$?"`.
- **Each case is its own test**, and every invocation runs against the same fixture reset to the
  same tree, so `$HOME`/`$PWD` observations are comparable and no shell sees another's effects.
- **Stderr is judged by default**: fsh must write a diagnostic exactly when the expectation does.
  `exact_stderr()` compares bytes for output an instrument produced; a literal expectation states
  a due diagnostic with `expect_diagnostic()`.
- **Known failures are strict**: a `known_failure` engine that starts passing fails the case until
  the marker is removed.

## Current scope

`compatibility_posix_programs` holds 19 small complete programs. They cover quoting and positionals; parameter defaulting, assignment, and pattern removal;
IFS splitting; pathname expansion; assignment-value whitespace and glob behavior; loops and
conditionals; functions; command substitution; arithmetic; subshell isolation; `case`; pipeline
status; quoted and expanding here-documents; file redirection; `break`/`continue`; negation; and
`&&`/`||` short-circuiting. They use POSIX shell syntax and compare output, exit status and stderr
bytes, run on the POSIX frontend only; whether such input also reaches the POSIX engine in auto
mode is the `compatibility_dispatch` and `compatibility_routing` corpora's concern.

This is a starter baseline, not a POSIX conformance suite. Passing it means only that these examples
match the two reference shells. It does not cover interactive behavior, job control, traps, the full
builtin set, locale behavior, or all standards edge cases. Bash-only syntax belongs with the
`bash_posix_only`/`bash_only` oracles in the same harness.

## Case history worth keeping

Small reproducers are why these cases exist; keep compatibility corrections tied to them.

- **`compatibility_posix_programs::command_substitution`** first exposed that assignment values were being field-split:
  a captured embedded newline became a space. Assignment words now use their own expansion path,
  which preserves whitespace and skips field splitting and pathname expansion.
- **`compatibility_posix_programs::assignment_no_globbing`** pins the companion rule: a glob metacharacter in an
  assignment value stays literal.
- **`compatibility_posix_programs::pipeline_status`** pins that a pipeline's status is the status of its **last** stage
  (`false | true` is `0`).
- **`compatibility_posix_programs::pathname_expansion`** exposed that a redirect target was only opened when the command
  actually wrote something, so the script's `: > baseline-a.glob` never created the file and the
  following glob stayed literal. POSIX establishes the redirection *before* the command runs, so
  `: > file` (and `> build.log` on any silent command) must create or truncate it. Fixed by applying
  redirections in source order to a descriptor table, which opens targets eagerly. The focused
  reproducers are `redirect/silent-command-still-creates-target` and
  `redirect/silent-command-still-truncates-target`.
- **Redirection order is semantics.** `redirect/stdout-then-merge-sends-both-to-file` and
  `redirect/merge-then-stdout-keeps-stderr` pin the pair that must stay distinguishable: `2>&1`
  duplicates whatever stdout points at *at that moment*, so `> out 2>&1` and `2>&1 > out` differ.
  That is only expressible with a table of descriptor destinations applied in order, which is why the
  POSIX evaluator rebinds entries of the environment's `DescriptorTable`
  (`crates/fshell-engine/src/descriptors.rs`, applied by `crates/fshell-posix/src/redirect.rs`)
  rather than a pair of `bool` flags — the flags were assigned and never read, which silently
  disabled `2>&1` entirely.
- **Descriptors are real open file descriptions.** Redirected input used to be a byte copy handed to
  every command, so `{ read a; read b; } < f` read the first line twice and `while read l; do …;
  done < f` never advanced. Every binding is now a file, pipe end or here-document pipe shared by
  the builtins and children that inherit it, so input is consumed only as far as each reader reads;
  descriptors above 2 and `exec` redirections work, and pipeline stages are joined by OS pipes. The
  `redirect/group-input-shares-one-offset` family pins this.
