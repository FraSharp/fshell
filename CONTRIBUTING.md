# Contributing to fshell

fshell is both a shell language and a Unix runtime, so changes can affect parsing, execution, external commands, and compatibility with other shells. Make the intended behavior clear first, then test it at the layer that owns it.

## Start with the behavior

For a bug, include the smallest command or script that demonstrates it and the behavior you expect. For a language or builtin change, describe what users will observe, including exit status, stdout/stderr, and interactions with pipelines where relevant. If behavior differs between the native and POSIX frontends, say so explicitly.

For changes that cross parser, evaluator, and runtime boundaries, sketch the intended semantics before making a broad refactor. An issue or draft pull request is a useful place to resolve design questions early.

## Find the right part of the tree

The Cargo workspace contains the root `fshell` package, 18 crates under `crates/`, and the `fshell-fuzz` package:

| Package | Responsibility |
|---|---|
| `fshell` (workspace root) | Binary startup and CLI wiring |
| `fshell-core` | Shared values, AST, and parser foundations |
| `fshell-ir` | The lowered program both frontends produce, and its capability plan |
| `fshell-capabilities` | Capability tokens and authorization registry |
| `fshell-engine` | Native evaluation, runtime environment, and pipeline execution |
| `fshell-semantic` | Shell-independent semantic actions and POSIX/native lowering |
| `fshell-builtins` | Builtin implementations and registration |
| `fshell-bridge` | External-command fallback and command-not-found behavior |
| `fshell-repl` | Interactive REPL, configuration, and history |
| `fshell-history` | The command ledger: SQLite storage and queries behind prompt history |
| `fshell-ls` | Git-aware directory listing library |
| `fshell-disk` | Filesystem primitives: dirent/stat normalization, disk usage, mount-table space |
| `fshell-render` | Diagnostic rendering and the output formatting core |
| `fshell-tty` | Unix terminal input, raw mode, ANSI primitives, and lifecycle guards |
| `fshell-terminal` | Ratatui backend, terminal sessions, and TUI runner |
| `fshell-sandbox` | Linux Landlock and macOS Seatbelt sandboxing |
| `fshell-git` | Git integration shared by listing and builtins |
| `fshell-posix` | POSIX shell parser and evaluator on the shared runtime |
| `fshell-fuzz` | Cargo-fuzz targets; intentionally excluded from ordinary test binaries |

For deeper detail, see `docs/LANGUAGE.md` for language semantics, `docs/ARCHITECTURE.md` for runtime structure, and `docs/LOCK-ORDERING.md` for lock safety.

## Build on a supported platform

fshell supports Unix systems: macOS and Linux. The workspace uses Rust edition 2024 and declares Rust 1.100 as its minimum version, checked by the `msrv` CI job.

```sh
git clone https://github.com/FraSharp/fshell.git
cd fshell
cargo build
```

The build needs only the Rust toolchain and a C compiler.

The history store compiles SQLite from source (rusqlite's `bundled` feature), so the build needs no system libraries; that C compile is the longest single step of a clean build. Where a system SQLite 3.45.3 or newer is present — always on macOS — you can link it instead:

```sh
export LIBSQLITE3_SYS_USE_PKG_CONFIG=1   # or put it under [env] in ~/.cargo/config.toml
```

This is `libsqlite3-sys`'s own switch; it only changes where SQLite comes from, and release binaries keep the bundled copy.

Build profiles: `dev` keeps line tables (file:line in backtraces) for workspace crates and no debug info for dependencies; `release` uses thin LTO so local release builds and `cargo install` stay parallel; `dist` (whole-program LTO, one codegen unit) is what the release workflow publishes. `cargo build --release --timings` writes a per-crate timing report to `target/cargo-timings/`.

## Choose checks for your change

At minimum, check formatting and run the tests that directly cover your change. Contributors are not expected to reproduce the full multi-platform CI matrix locally; run broader workspace tests, fuzz checks, audits, or benchmarks when the change warrants them.

The root package contains only the command-line application and its unit tests. Behaviour is specified under `tests/specifications` and run with `fshell-test-runner`: the `library` suite exercises crates in process, and the `executable` suite drives the built `fsh` through a fixture with an isolated environment. A specification that needs a terminal (the line editor, a selector, handing the terminal to an external command) runs `fsh` on a pseudo-terminal with `ShellFixture::terminal` and asserts on the screen a user would see. `cargo test` runs the root package; `cargo test --workspace --lib --bins --exclude fshell-fuzz` runs the unit tests of every workspace member. The fuzz package is excluded because its targets are libFuzzer binaries: `--bins` selects them, and the run starts fuzzing instead of running tests. `cargo check -p fshell-fuzz` compiles them, and `cargo fuzz run <target> -- -max_total_time=60` runs one under libFuzzer. Integration tests under `tests/specifications` need the runner, so the workspace command selects `--lib --bins`.

| Command | What it checks |
|---|---|
| `cargo fmt --check` | Rust formatting |
| `cargo build` | Debug build |
| `cargo test` | Root package unit tests |
| `cargo test --workspace --lib --bins --exclude fshell-fuzz` | Unit tests across workspace members |
| `cargo run -p fshell-test-runner` | All specifications under nextest (needs `cargo-nextest`, plus `bash` 5.3+, `dash`, `ls`, `du` and `git` on `PATH`; an `ls` that is a symlink to `fsh` is refused as a reference) |
| `cargo run -p fshell-test-runner -- --suite executable --filter 'test(compatibility_composition::)'` | Pipeline and composition compatibility cases |
| `cargo run -p fshell-test-runner -- --suite containment` | PID-namespace containment (native Linux only; needs unprivileged user namespaces, which Ubuntu's AppArmor denies until `kernel.apparmor_restrict_unprivileged_userns=0`) |
| `cargo clippy --all-targets -- -D warnings` | Clippy checks for all root-package targets |
| `cargo clippy --workspace --all-targets -- -D warnings` | Workspace libraries, tests, examples, benchmarks, and fuzz targets |
| `RUSTDOCFLAGS='-D warnings' cargo doc --locked --workspace --no-deps` | Rustdoc for every workspace member, with warnings denied |
| `cargo check -p fshell-fuzz` | Fuzz-target compilation |
| `cargo fuzz run <target> -- -max_total_time=60` | One fuzz target under libFuzzer (needs a nightly toolchain and `cargo-fuzz`) |
| `cargo audit` | Dependency vulnerability audit |
| `cargo bench` | Criterion benchmarks |

CI checks root-package targets on every native runner and the whole workspace on `ubuntu-latest`.

Production panic/unwrap checks remain enabled. Existing test modules that intentionally panic on failed fixture preconditions or assertions use narrowly scoped, documented `#[expect]` attributes, not a global lint exemption. Unfulfilled lint expectations fail the warning-denied gate. Prefer descriptive `expect` messages in new fixtures and propagate errors from search callbacks so unexpected output fails the test.

CI runs on pushes and pull requests to `main`. The root package is built, tested, and linted on all four native targets:

| Runner | Rust target |
|---|---|
| `ubuntu-latest` | `x86_64-unknown-linux-gnu` |
| `ubuntu-26.04-arm` | `aarch64-unknown-linux-gnu` |
| `macos-15-intel` | `x86_64-apple-darwin` |
| `macos-latest` | `aarch64-apple-darwin` |

An `msrv` job checks the declared Rust 1.100 floor on `ubuntu-latest`. Formatting, the native-language baseline, fuzz-target compilation and fuzzing, rustdoc warnings, and `cargo audit` run on `ubuntu-latest` only. Releases build and package all four targets on `v*` tags with `--profile dist` (whole-program LTO; the everyday `release` profile uses thin LTO so local release builds and `cargo install` stay parallel); the exact jobs are in [the CI workflow](.github/workflows/ci.yml) and [the release workflow](.github/workflows/release.yml).

## Publish to crates.io

The workspace publishes as a family: `fshell` plus its library crates. Every member inherits `version` and `rust-version` from `[workspace.package]`, and every internal dependency in `[workspace.dependencies]` carries the same version requirement — the `release_metadata` library specification asserts both (`cargo run -p fshell-test-runner -- --suite library --filter 'test(release_metadata::)'`), so a version bump must update the workspace version and the dependency entries together.

```sh
cargo package --workspace --no-verify --exclude fshell-fuzz --exclude fshell-specifications --exclude fshell-test-support --exclude fshell-test-runner   # manifests, file lists and sizes
cargo login
cargo publish --workspace --exclude fshell-fuzz --exclude fshell-specifications --exclude fshell-test-support --exclude fshell-test-runner
```

`cargo publish --workspace` walks the dependency order and waits for each crate to appear in the index. Before the first release the siblings do not exist in the registry yet, so `--dry-run` cannot complete; review the packaged trees with `cargo package --list` instead. `include` patterns are gitignore-style, so the root package anchors its paths with a leading `/` — a bare `LICENSE` or `README.md` matches at any depth and drags unrelated files into the crate. Published versions can be yanked but never replaced. `fuzz/` and the three test packages are `publish = false`, and `--workspace` would still package them, so both commands exclude them.

## Error codes

`crates/fshell-core/src/diagnostic/index.rs` is the only table of codes. Each entry in `define_codes!` declares the id, name, category, default severity and class, description, aliases and related codes; `Code::ALL`, `explain` and the generated `docs/ERRORS.md` read that table, so they cannot drift. A code that no longer has a producer moves to `RETIRED` with a reason and a replacement, never back into the live table: an id is never reused, and an old note stays explainable.

Adding a code means adding it to `define_codes!`, deciding its `Code::posix_presentation`, and regenerating the index:

```sh
cargo run -p fshell-test-support --bin error-index -- --write docs/ERRORS.md
```

The `error_index` specification compares the committed file byte-for-byte with the generator, and `error_explanations` checks `explain` against the same table. A diagnostic carries a `Code`, never a code string, and its `docs_url` links to that code's section.

`Diagnostic::engine` is a failure that aborts the statement; `Diagnostic::command` is a failure that leaves its status and carries on; `Diagnostic::warning` is an advisory, configurable through `error_policy`. Notes, help, suggestions, related diagnostics and a machine-applicable `Fix` are part of the same value, so every renderer and the JSON record see them.

## Built-in reference

Every builtin is declared by a `CommandSpec` in its crate, and `docs/BUILTINS.md` is generated from the registered specifications: each command's summary, usage, description, reference-only notes, examples, options, operands, subcommands and contract. A command's notes appear under `Details` in the reference and never in `--help`. A builtin registered without a specification is listed in the reference as a gap. Do not edit the reference by hand; after changing a specification, regenerate it:

```sh
cargo run -p fshell-specifications --example builtin-reference -- --write docs/BUILTINS.md
```

The `builtin_reference` library specification compares the committed file byte-for-byte with the renderer, so a specification that changes without the reference fails the suite.

## Treat shell compatibility as test data

The compatibility corpus is `tests/specifications/tests/compatibility_*.rs`, with its harness in `tests/specifications/src/compatibility/`. Each case is one test, declared as data with `compatibility_cases!`. There are two frontends, `Native` and `Posix`; `Auto` invokes fsh without forcing either and tests runtime routing (including POSIX shebang detection), rather than representing a third language implementation.

- Each case names the engine or engines it covers (`Native`, `Posix`, or `Auto`). Test each affected engine independently; success in one must not conceal a defect in another. `expect_engine` additionally requires the engine auto mode routes to.
- The POSIX oracle requires `bash --posix` and `dash` to agree, and a disagreement fails the case: rewrite it to observe only what POSIX specifies. Use the Bash-specific oracles for behavior POSIX shells do not define, and a literal expectation for native behavior no reference shell models. A reference that runs out of time produced no result, so the case fails as an infrastructure error instead of accepting a hang as the expectation.
- Standard error is judged: fsh must write a diagnostic exactly when the expectation does (`exact_stderr()` compares bytes; `expect_diagnostic()` states one for a literal).
- Mark an expected current failure with `known_failure(id, reason, engines)`. The marker is strict: remove it once the case passes.
- Keep `argvdump` output non-JSON. The native engine can decode and re-encode JSON output before the harness observes it.
- The fixture resets its directories and tree before every invocation, keeping every absolute path. Preserve that isolation for cases that mutate files or depend on environment state.

The native golden baseline lives in `scripts/fsh-language-baseline/` and is run in CI by `scripts/fsh-language-baseline.sh` on Ubuntu x86_64.

## Make review straightforward

Keep a pull request focused. Its description should identify the behavior changed, why the change is needed, which engines or platforms are affected, and the checks that were run. Include documentation updates for user-visible language, builtin, or CLI changes. For terminal UI changes, a short recording or screenshot can help reviewers understand the interaction.

## Commit subjects

Project history generally uses `<scope>: <lowercase imperative summary>`, with scopes for a crate or area such as `builtins`, `parser`, `ci`, `tests`, or `docs`. Explain the motivation and behavior change in the commit body; keep unrelated changes in separate commits.

## License

fshell is distributed under the [GPL-3.0-or-later](LICENSE) license.
