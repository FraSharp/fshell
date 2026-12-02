# fshell architecture

this document describes the internal architecture of fshell (`fsh`) — workspace crate structure, execution model, memory layout, and runtime subsystems.

---

## table of contents

- [overview](#overview)
- [workspace map & dependency graph](#workspace-map--dependency-graph)
- [binary & startup lifecycle](#binary--startup-lifecycle)
  - [entry point & multicall routing](#entry-point--multicall-routing)
  - [initialization sequence](#initialization-sequence)
  - [light boot vs full boot](#light-boot-vs-full-boot)
  - [session handoff persistence](#session-handoff-persistence)
- [core data model & memory layout](#core-data-model--memory-layout)
  - [the `Val` enum](#the-val-enum)
  - [interned map keys with `Ustr`](#interned-map-keys-with-ustr)
  - [`ObjectGraph` storage](#objectgraph-storage)
  - [capabilities & `ResourceHandle`](#capabilities--resourcehandle)
- [environment state (`Env`)](#environment-state-env)
  - [modular composition](#modular-composition)
  - [variable scoping](#variable-scoping)
  - [runtime lock ordering](#runtime-lock-ordering)
- [pipeline execution & async dataflow](#pipeline-execution--async-dataflow)
  - [tokio streaming model](#tokio-streaming-model)
  - [command dispatch hierarchy](#command-dispatch-hierarchy)
  - [stage execution](#stage-execution)
  - [boundary serialization](#boundary-serialization)
- [posix polyglot integration (`fshell-posix`)](#posix-polyglot-integration-fshell-posix)
  - [in-process execution](#in-process-execution)
  - [transparent dispatch](#transparent-dispatch)
- [crate deep dives](#crate-deep-dives)
  - [fshell-core](#fshell-core)
  - [fshell-capabilities](#fshell-capabilities)
  - [fshell-engine](#fshell-engine)
  - [fshell-builtins](#fshell-builtins)
  - [fshell-bridge](#fshell-bridge)
  - [fshell-posix](#fshell-posix)
  - [fshell-ls](#fshell-ls)
  - [fshell-git](#fshell-git)
  - [fshell-render](#fshell-render)
  - [fshell-sandbox](#fshell-sandbox)
  - [fshell-repl](#fshell-repl)
- [security & sandboxing](#security--sandboxing)
- [performance architecture](#performance-architecture)

---

## overview

fshell is built as a modular rust workspace (edition 2024, unix-only for macOS and Linux).

instead of treating all data as untyped byte streams, fshell routes structured `Arc<Val>` payloads across asynchronous tokio channels while maintaining zero-friction compatibility with unix external binaries and posix scripts.

key architecture traits:
- **single binary**: the root package builds one binary (`fsh`). symlinked utility invocations (e.g. `ls`) trigger multicall dispatch without launching the full REPL.
- **in-process polyglot engine**: `.fsh` scripts, inline POSIX blocks (`sh { ... }`), and POSIX shell scripts run against the same live `Env` state without spawning intermediate subprocesses.
- **fast data structures**: `Ustr` interned string keys eliminate string hashing and allocation on field lookups; `FxIndexMap` maintains record insertion order and hashes with `fxhash`. maps keyed by names the user's own configuration and scripts supply use `fxhash` too; maps keyed by file paths read from a directory tree or repository use std's randomly seeded `HashMap`, so a crafted tree cannot force collisions.

---

## workspace map & dependency graph

the workspace is layered: a crate depends only on crates in the layers below it. each crate's `Cargo.toml` is the source for its dependencies and its one-line `description`; the lists below name only the fshell crates each one uses.

```
fshell (fsh)       bridge builtins capabilities core engine history posix render repl terminal
fshell-repl        bridge builtins core engine git history ls render terminal tty
fshell-posix       bridge core engine
fshell-builtins    capabilities core disk engine git history ls render sandbox search semantic terminal
fshell-bridge      core engine sandbox tty
fshell-history     core engine
fshell-engine      capabilities core render tty
fshell-ls          disk git tty
fshell-capabilities, fshell-ir, fshell-sandbox, fshell-semantic          core
fshell-render    core tty
fshell-terminal    tty
fshell-core, fshell-disk, fshell-git, fshell-search, fshell-tty   (none)
```

| Crate | Responsibility | Key external dependencies |
|---|---|---|
| `fshell-tty` | Unix input decoding, raw mode, escape sequences and their parsing, window size, lifecycle guards | `libc`, `futures` |
| `fshell-search` | typed, cancellable filesystem traversal and content search | `ignore`, `grep-searcher` |
| `fshell-core` | AST, parser, the `Val` type system, themes, diagnostics | `ustr`, `indexmap`, `chrono` |
| `fshell-ir` | the lowered program both frontends produce: words, statements and capability plans | `serde` |
| `fshell-disk` | directory entries, disk usage and filesystem space | `rayon`, `globset` |
| `fshell-git` | git metadata and status without git subprocesses | `gix` |
| `fshell-terminal` | ratatui backend, scoped terminal sessions, TUI runner | `ratatui` |
| `fshell-capabilities` | capability tokens and the checks against them | `globset` |
| `fshell-render` | one sink per destination: human, compact, explain, JSON and POSIX diagnostic rendering, plus the output formatting core | `annotate-snippets` |
| `fshell-sandbox` | landlock (Linux) and SBPL (macOS) confinement for external commands | `libc` |
| `fshell-semantic` | the shell-independent semantic action layer | `serde` |
| `fshell-ls` | directory listing, file colours, metadata formatting, tree layout | `rayon` |
| `fshell-engine` | evaluator, pipeline executor, reactive streams, `Env`, CSV and command specifications, and the terminal presentation of values | `tokio`, `notify`, `csv-core`, `nu-ansi-term` |
| `fshell-history` | the command ledger: SQLite schema, recording, queries and stats | `rusqlite` |
| `fshell-bridge` | external commands: resolution, launch, confinement and byte streams | `tokio` |
| `fshell-builtins` | the built-in commands registered into `Env` | `ratatui`, `nucleo-matcher` |
| `fshell-posix` | the POSIX frontend and runtime | `brush-parser` |
| `fshell-repl` | interactive prompt, FTUI line editor, completions, config TUI | `ratatui`, `nucleo-matcher`, `nu-ansi-term` |

---

## binary & startup lifecycle

### entry point & multicall routing

`src/main.rs` builds a single-threaded tokio runtime (`Builder::new_current_thread().enable_all()`) and enters `fshell::run()`.

before initializing the shell, argv[0] is inspected for multicall routing:
- if argv[0] is `ls` (via symlink or direct exec), `fshell::run_utility()` runs the standalone utility and terminates immediately without allocating the engine or REPL. The interactive shell deploys such `ls` symlinks (`fshell_engine::multicall`), so scripts and Makefiles reach the in-process `ls` too. The in-process `ls` takes only what its `CommandSpec` admits; any other command line (`ls -F`, `ls -m`, a non-UTF-8 argument, `ls --help`) is handed to the next `ls` on `PATH` that is neither a shim of this shell nor the running binary, by `exec`, so its output, exit status and signals are the utility's. With no such `ls`, the utility reports the usage error itself.
- otherwise, the process continues into CLI argument parsing (`src/lib.rs`).

### initialization sequence

every session initializes components in strict bottom-up dependency order:

1. **`fshell_core::init()`**: registers core diagnostics and error formatting hooks.
2. **`fshell_capabilities::init()`**: prepares the security capability subsystem.
3. **`Env::new()`** or **`Env::for_command()`**: creates the central runtime environment.
4. **`fshell_builtins::init(&env)`**: registers all active builtin command handlers.
5. **`fshell_bridge::init(&env)`**: registers external command fallback dispatch and glob expansion.
6. **`init_posix_handler()`**: registers the `fshell-posix` execution callback into `fshell-engine`.
7. **startup files**: `fshell_engine::startup` applies the options saved in `settings.toml`, sources the login profiles for a login shell, and for an interactive one the `host_rc` files, saved functions and aliases, `init.fsh` and saved hooks (see [startup files](CONFIGURATION.md#startup-files)).
8. **path cache warmup** (interactive only): the REPL runs `warmup_path_cache()` to start the PATH watcher and prefetches the binary lookup index in the background. One-shot `-c` and script processes skip it: exact lookups probe `$PATH` directly.
9. **REPL or execution**:
   - `fsh -c <cmd>`: executes the inline command and exits.
   - `fsh <script.fsh>`: executes the file non-interactively.
   - `fsh`: starts `fshell_repl::init(&env)` and launches the interactive FTUI. On a terminal that cannot be driven (`TERM` unset, empty or `dumb`, as in an Emacs shell buffer; `fshell_engine::term_supports_ui`) it reads plain lines in the terminal's own cooked mode instead, and no raw-mode or fullscreen interface (pickers, `help` browser, history explorer, `select`, pager, inspector, prompt customizer) opens.

### light boot vs full boot

on either path, the reactive cell scheduler starts with the first `$=` declaration, so a shell that declares no cell never runs it.

- **`-c` path (`Env::for_command()`)**: lightweight boot omitting session handoff, history database open, and FTUI terminal raw mode.
- **interactive path (`Env::new()`)**: full boot with SQLite history (`history.db`), frecency tracking (`frecency.db`), prompt segment renderers, and signal traps.

### session handoff persistence

fshell implements seamless runtime reloading (`reload --full`) via `fshell_engine::handoff`.

the running session serializes its live state to JSON:
- global and local variables
- defined user functions
- the whole capability policy: held grants, the deny list, strict mode and the sealed state
- reactive pipeline definitions
- shell options and cwd

the new binary is launched with `--handoff <path>`, which deserializes the state into the fresh `Env` before the user interacts with the prompt. a POSIX subshell or background job receives the same state, so it decides under the same policy as the shell that started it.

---

## core data model & memory layout

### the `Val` enum

the universal data currency across all fshell crates is `Val` (`crates/fshell-core/src/val.rs`):

```rust
pub enum Val {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    List(Vec<Val>),
    Map(FxIndexMap<Ustr, Val>),
    DateTime(chrono::DateTime<chrono::Utc>),
    Blob(Vec<u8>),
    ObjectGraph {
        root: NodeId,
        graph: Arc<GraphStorage>,
    },
    Capability(ResourceHandle),
    ReactiveStream(tokio::sync::watch::Receiver<Vec<Val>>),
}
```

### interned map keys with `Ustr`

`Val::Map` uses `FxIndexMap<Ustr, Val>`.

`Ustr` is an interned string handle representing an immutable string in a global string pool. looking up a field like `item.status` or `record.cpu` performs an integer/pointer comparison ($O(1)$) rather than a string hash and equality loop across thousands of items.

### `ObjectGraph` storage

`Val::ObjectGraph` stores directed property graphs:

```rust
pub struct GraphStorage {
    pub nodes: FxHashMap<NodeId, NodeData>,
    pub edges: FxHashMap<NodeId, Vec<EdgeData>>,
}
```

graph nodes and edges store property dictionaries (`FxIndexMap<Ustr, Val>`). equality checks between two graphs execute an `Arc::ptr_eq` fast path before performing structural comparisons.

### capabilities & `ResourceHandle`

security privileges are represented by `ResourceHandle` variants:

```rust
pub enum ResourceHandle {
    ReadDir(PathBuf),
    WriteDir(PathBuf),
    ReadFile(PathBuf),
    WriteFile(PathBuf),
    NetworkSocket(String),
    NetworkAll,
    ReadEnv(String),
    WriteEnv(String),
    ProcessSpawn,
    ProcessSpawnPath(String),
}
```

---

## environment state (`Env`)

### modular composition

the central `Env` struct in `crates/fshell-engine/src/lib.rs` delegates state across modular sub-structures:

```rust
pub struct Env {
    pub vars: Arc<RwLock<FxHashMap<String, Val>>>,
    pub local_vars: Option<Arc<LocalScope>>,
    pub fns: Arc<RwLock<FxHashMap<String, (Vec<Param>, Option<String>, Vec<Stmt>)>>>,
    pub aliases: Arc<RwLock<FxHashMap<String, String>>>,
    pub builtins: Arc<RwLock<FxHashMap<String, BuiltinHandler>>>,
    pub caps: Arc<CapsSubsystem>,
    pub hooks: Arc<HooksSubsystem>,
    pub reactive: Arc<ReactiveSubsystem>,
    pub prompt: Arc<PromptSubsystem>,
    pub job_control: Arc<JobControlSubsystem>,
    pub options: Arc<RwLock<ShellOptions>>,
    pub profiler: Arc<RwLock<ProfilerState>>,
    pub ast_cache: Arc<RwLock<AstCache>>,
}
```

all internal synchronization uses `parking_lot::RwLock` (re-exported via `fshell_core::RwLock`).

### variable scoping

- **`env.push_scope(locals)`**: creates a cloned child `Env` whose `local_vars` is a new `LocalScope` frame linked to the current one. lookups walk outward through the chain (so loop bodies and `filter`/`map` stages still see function parameters) and then fall through to the environment; writes update the innermost frame that already holds the name, so mutating a parameter inside a block stays visible after it.
- **built-in variables**: special shell variables (`$?`, `$#`, `$@`, `$*`, `$0`..`$9`) are resolved dynamically during variable lookup.

### runtime lock ordering

to guarantee deadlock freedom across concurrent pipeline stages and background tasks, the engine enforces a strict lock acquisition hierarchy (`docs/LOCK-ORDERING.md`):

$$\text{caps} \longrightarrow \text{vars} \longrightarrow \text{fns} \longrightarrow \text{jobs} \longrightarrow \text{reactive} \longrightarrow \text{caches} \longrightarrow \text{tracked} \longrightarrow \text{options}$$

in debug builds, acquiring locks out of order panics immediately via runtime instrumentation macros (`lock_caps!`, `lock_vars!`, `lock_fns!`, etc.). locks are never held across `.await` yield points or subprocess spawns.

---

## pipeline execution & async dataflow

### tokio streaming model

pipelines execute asynchronously. each stage runs in its own tokio task, communicating with downstream consumers via bounded `mpsc` channels (`crates/fshell-engine/src/pipeline.rs`):

```rust
pub enum ControlPayload {
    Stderr(StderrPayload),
    Diagnostic(Diagnostic),
}

pub enum StderrPayload {
    Text(String),
    Bytes(bytes::Bytes),
}

pub enum PipelinePayload {
    Data(Arc<Val>),
    Bytes(bytes::Bytes),
    Control(ControlPayload),
}
```

- structured data is passed as `PipelinePayload::Data(Arc<Val>)`, avoiding deep memory clones between stages.
- byte streams from external binaries are converted into line-buffered `Val::String` items or forwarded directly to stdout.

### command dispatch hierarchy

when executing a command stage in a pipeline, resolution follows this order:

1. **alias expansion**: expands registered aliases unless shadowed by built-in keywords.
2. **user-defined function**: executes matching `fn` definitions in a scoped local frame.
3. **built-in command**: invokes the matching in-process `BuiltinHandler`.
4. **fallback handler (`fshell-bridge`)**: searches system `$PATH` via the path cache, checks capabilities, applies sandboxing profiles, and spawns the external process.

### stage execution

before a pipeline that produces its own input starts, `shape::check` (`crates/fshell-engine/src/shape.rs`) follows the fields the producer's contract schema declares through the stages and rejects a stage naming a field none of its records carry (`FSH-PIPE-004`). completion reads the same inference (`shape::output_fields`). a declared field also carries a `Kind` (`crates/fshell-engine/src/contracts.rs`), and the engine's display resolves the schema of the pipeline it writes (`shape::producer_fields`) into the kinds each cell is written with (`presentation::write_records`), so what a value means decides how it is written rather than what its field happens to be called.

a redirection that writes to a file calls `undo::preserve` (`crates/fshell-engine/src/undo.rs`) before opening it, in both engines. the REPL and `-c` bracket each command line with `undo::begin_step`/`finish_step`; a child shell joins its parent's step through the handoff's `undo_step`, and the shell that began the step seals it with each file's state at the end, which `undo` checks before restoring.

each stage receives its input in the representation its contract names. the engine converts at the edge into the stage (`adapt_input` in `crates/fshell-engine/src/pipeline.rs`): bytes are decoded line by line for a stage that reads records, records are encoded for a stage that reads bytes, and a stage that declares `Either` keeps what arrived. this is the only conversion point; producers write what they write, and a producer that can read its own text (the bridge's table grammars for `ps`, `mount`, `ls -l`, `rg` and `grep`) decodes before the edge only for a stage that reads records.

pipeline keywords (`filter`, `map`, `sort`, `mark`, `count`, `limit`, `traverse`) run as native streaming transformers inside the engine and read records. `grep` is a builtin, not a keyword stage: it reads either representation and matches text lines or record fields.

when a keyword is followed by a command-line flag (`sort -u`), the parser escapes keyword handling and delegates the call to external binary execution.

### boundary serialization

when a stage that reads bytes follows one that produces records, the stage edge encodes the values into the bytes an external command receives on its standard input (`external_text`, one record per line, a `Blob` verbatim). boundary operators are the explicit alternative, parsing text into records or rendering records in a chosen format:
- `@json`: writes JSON arrays or line-delimited JSON.
- `@yaml`: serializes YAML documents.
- `@msgpack`: writes binary MessagePack streams.
- `@text`: writes the plain text of each value.
- `@csv`: emits comma-separated rows.
- `@table`: serializes records as a table framed by `|`, a text form rather than the table a person is shown.
- `@bar`: renders terminal horizontal distribution charts.
- `@inspect`: opens the interactive table inspector at a terminal, and a table elsewhere.

---

## posix polyglot integration (`fshell-posix`)

### in-process execution

`fshell-posix` provides a full POSIX-compliant parser and evaluator. it does not invoke `/bin/sh` or `/bin/bash`.

instead, the POSIX abstract syntax tree (from `brush-parser`) executes against the same `fshell_engine::Env`:
- POSIX shell variables read and write to `env.vars`; the exported environment is the `env` map.
- POSIX functions register into `env.posix_fns`, keeping the redirections written after their body.
- I/O goes through `env.descriptors`, the environment's file-descriptor table
  (`fshell_engine::descriptors`). Every entry is a real open file description: a file, a pipe end,
  a here-document's pipe. The table starts with every descriptor the shell process inherited, and
  those leave the shell only through it, so a child shell keeps the numbers its parent handed it
  and a number the script closes reaches no child. Redirections rebind entries in source order and are undone when the
  command finishes (`fshell_posix::redirect`); `exec` keeps them. Builtins read and write through
  the table, and children start with a copy of it, so a builtin and a child share one input and
  each consumes only what it reads.
- pipeline stages run concurrently, each in a copied environment, joined by OS pipes, so external
  stages exchange bytes without passing through the shell.
- subshells `( … )` and async lists `cmd &` run in child `fsh` processes. The parent writes one
  private handoff file holding its state and the already-parsed list with its positional
  parameters, `$0` and `$$` (`fshell_engine::background`, `fshell_posix::child`), and starts the
  child with `--child <path>`; the child removes the file once read, and nothing is re-parsed from
  source text. The file only crosses from parent to child, so it is never synced to disk.
- external commands are resolved against the shell's `PATH` and launched with `posix_spawn`
  (`fshell_engine::job_control::configure_child_launch`); only a terminal handoff or a descriptor
  above 2 needs a `pre_exec` hook.

### transparent dispatch

the shell seamlessly switches execution modes:
1. **shebang detection**: `source script.sh` automatically routes to `fshell-posix` if the file begins with `#!/bin/sh` or `#!/bin/bash`.
2. **inline blocks**: `sh { ... }` blocks parse the inner string as POSIX source and evaluate it in-process.
3. **CLI flag**: `fsh --posix script.sh` evaluates the entire file in POSIX mode.
4. **auto mode**, interactive: the native parser runs first; when it rejects an input that is wholly
   valid POSIX, `fshell-posix` gets it. The capability table (`compat.rs`) diverts input native
   parses but cannot give POSIX meaning (`$@`/`$*`, `~user`, a bare `exec` with a redirection) before
   anything executes. Everything else runs natively, so the prompt keeps fsh's in-process commands.
5. **auto mode**, script or `-c`: compatibility-first. Input the shell grammar accepts runs on
   `fshell-posix`; a native-only construct (`let`, `fn`, `match`, `sh { ... }`, a native pipeline
   stage, …), a command only fsh provides (`intent`, `config`, `json`, …), or a shell command
   invoked with a flag only its native specification declares (`export -U`) stays native. Neither
   policy ever reinterprets a native-only construct as POSIX, even where a POSIX parser accepts the
   same words as command names. An input that begins a POSIX compound command and stops before it
   closes is the POSIX parser's error, so it names the keyword the input is missing
   (``expected `done` ``) instead of reporting the construct as non-native syntax.

   External commands launched from either engine pass the same preflight (destructive-pattern guard,
   `ProcessSpawn` and network capabilities) before path resolution. Native builtins keep their
   structured values; when a value crosses a process or file boundary it is rendered as external
   text — JSON objects for maps, newline-separated elements for lists.

---

## crate deep dives

### fshell-core
contains no dependencies on other workspace crates. defines the AST grammar (`Expr`, `Stmt`, `PipelineStage`), the `Parser` implementation, the `Val` enum, and the unified error system: `Diagnostic` with its `ErrorCode` taxonomy (`FSH-*-###`) and generated index, self-contained `Span`s, `Fix` edits a caller can apply, and `ParseError`. Typed errors convert once at each boundary; `Diagnostic` is the only type that crosses a crate, stage or process boundary.

### fshell-capabilities
maintains capability tokens, tracks permission grants, and verifies file path prefixes and socket rules before operations run.

### fshell-engine
the runtime engine. implements `eval_stmt`/`eval_expr` returning `Result<Flow, Diagnostic>` where `Flow { Normal, ConditionFalse, Break, Continue, Return(Val), Exit(i32), Interrupted }` separates control flow and interrupts from errors, pipeline orchestration via `PipelineFailure { ConditionFalse, Reported { status, diagnostic }, Hard(Diagnostic) }`, reactive watch cells, session handoffs (including the last diagnostic and its snippet), AST caching, and execution profiling.

### fshell-builtins
registers the shell's built-in commands: navigation and listing, the record queries (`ls`, `ps`, `du`, `df`, `git`, `history`, `doctor`), the structured text tools (`json`, `csv`, `diff`, `string`), and the capability, sandbox and replace commands. a builtin registered with a `CommandSpec` (`fshell_engine::command`) has its arguments parsed by the spec's signature before its handler runs, and the same spec is its help, its contract and its section in the generated `docs/BUILTINS.md` (`fshell_engine::command::reference`).

### fshell-bridge
handles external subprocess execution, process IO pipes, argument globbing, and the "install it with ..." lookup for a program `PATH` lacks. the "did you mean?" ranking lives in `crates/fshell-engine/src/suggestions.rs`, whose command-not-found constructor attaches the correction to every report of a missing command; the engine's pipeline decides what the interactive shell does with it.

### fshell-posix
contains the POSIX grammar lexer, parser, and interpreter that operates directly on `fshell_engine::Env`.

### fshell-ls
high-performance file listing library. inspects filesystem metadata, queries `fshell-git` for repo status, formats human-readable file sizes, and renders the column grid, long, one-per-line and tree layouts a listing writes when its output is not presented from records.

### fshell-git
fshell-owned Git domain API backed by gitoxide. Repository discovery, objects,
refs, index decoding, ignore matching, and worktree status stay behind this
crate's public types, so shell consumers do not depend on gitoxide types. It
currently supports non-bare SHA-1 repositories; sparse-index status returns an
explicit unsupported-feature error because gitoxide's status diff cannot
compare sparse indexes.

### fshell-render
renders every `Diagnostic` through one `Sink`. A sink resolves the configured format, colour, width and glyphs for its destination once, classifies the diagnostic once, and produces the text that destination writes: a framed human report with source excerpts, a compact line naming the location and code, the code's explanation, one JSON object on one line, or POSIX shell text.

`Auto` is human on a terminal and compact everywhere else, so a redirected stderr is grep-able and an interactive shell still draws the excerpt. `ColorChoice` resolves colour for the same destination, `NO_COLOR` and `TERM=dumb` are honoured through one resolver, and the width comes from `COLUMNS`, then the terminal, then 100. A record's `rendered` text is always human, colourless, width 100 and unicode, so it does not depend on where the record was printed.

A diagnostic can also carry the shell's own trailing line, which belongs to the report rather than to the diagnosis: every text format ends with it, and `json` carries it inside the record's `rendered` text rather than after the object, so a record is still one object on one line. The deferred command correction uses it for the edit it offers, so the offer and the report cannot be separated by a repaint.

`annotate-snippets` draws the framed report, and is used only here. `Code::posix_presentation` is exhaustive, so a new code cannot reach a POSIX run without deciding whether it is written exactly, plainly, or through the rich report. The explain format prints a code's metadata, related codes and `docs_url`, which anchors its section in the generated `docs/ERRORS.md`; human and compact reports stay terse and do not print the link.

The crate also holds the one formatting core command output crosses: `format_value` writes one value's own bytes and `format_record` one record, in an `OutputMode`: `Data` for a pipe, file, capture or external command, `Display` for a person. `FormatCtx` carries what a destination resolved once — the record fields and their kinds (`Field`, `Kind`), the width a layout may use, whether to paint, and the theme — so a formatter never asks where its bytes are going. The engine's `external_text` and `record_bytes` are thin shims over the `Data` mode, and the terminal rendering of records is still the engine's presentation module.

### fshell-sandbox
prepares kernel confinement for external commands, which `fshell-bridge` installs on the ordinary child process:
- **Linux**: a Landlock ruleset built in the parent; the child restricts itself before `exec`.
- **macOS**: an SBPL (Seatbelt) profile compiled in the parent and entered with `sandbox_init` before `exec`.

### fshell-repl
the interactive terminal frontend: its own line editor (FTUI) drawn with Ratatui, the interactive configuration editor (`config tui`), the prompt customizer, the history explorer, the table inspector (`explore`, `@inspect`) that every session installs, fuzzy completion menus, and live line analysis. a builtin's completion description and the options offered after it are read from its `CommandSpec`.

On every edit the editor asks `fshell_engine::line::analyse_line` what the line would do. The line is parsed by the engine that would run it, routed exactly as the prompt routes it: the native parser records the role it gave each word (`fshell_core::syntax`), and a line native refuses and POSIX accepts is read by the POSIX analyser that `fshell-posix` registers, which takes the command names from the brush AST and treats a word token no AST word covers as a reserved word. Command names are resolved in dispatch order, and every pipeline is checked against its producers' record schemas (`fshell_engine::shape`) with the names the line itself binds counted as bound. The highlighter colours words from these roles and finds only the lexical classes (quotes, expansions, comments, here-documents) itself, so it holds no keyword or command list and cannot disagree with what Enter does.

The ordinary FTUI prompt uses a stream-oriented Ratatui backend. It saves the
terminal's current cursor as an opaque origin, emits frame rows from that origin,
and lets the terminal perform natural soft wrapping. The REPL tracks whether the
origin column is known: fshell-owned CRLF transitions establish column zero,
while a command that may hand the real TTY to a child invalidates that knowledge.
Only an unknown or nonzero origin reserves one possible first-row wrap while
sizing and clearing the surface. Known column-zero transitions use the terminal's
bottom row without a permanent spacer. The editor restores its origin and replays
the same row content to place the cursor, so cursor placement follows the
terminal's own wrapping decisions. Input longer than a row wraps onto further
rows rather than scrolling sideways: the prompt and a single-line command wrap
as one stream, as the terminal wraps the committed transcript, and each line of
a multi-line command wraps inside its gutter.
On submission, it commits the prompt and command before running it. The
transcript does not hand the terminal over wholesale: the line editor keeps its
raw terminal, and whatever needs a cooked one borrows it at the moment it needs
it and gives it back afterwards (`fshell_engine::lend_terminal_to_child`,
traced as `terminal.handover`; `cook_terminal_for_reading` and
`raw_terminal_for_reading` for in-process readers). A foreground child borrows
it for its whole life whatever its own standard streams are wired to, because it
may open `/dev/tty`; `exec` and `reload --full` cook it before the image is
replaced, so the successor does not save a raw terminal as its baseline. A
command the shell runs in its own process therefore leaves the keys typed while
it runs to the editor, unless it reads a line or keys itself. After a child
exits, terminal modes are restored without unconditionally appending another
line feed. Output that already ended a line is therefore followed directly by
the next prompt.
Right prompts use a separate following row so their alignment starts from a
known column.

The origin is a cursor position, not a full terminal-state snapshot: relative
row reservation can clear a deferred wrap left at the right margin by a child.
That exact-margin child handoff remains terminal-specific without a cursor
query or a PTY-mediated terminal model.
Full-screen interfaces keep their own Ratatui terminal lifecycle and
known-coordinate model.

The inline prompt never enables mouse reporting. It writes the semantic prompt
marks instead: `OSC 133;A;click_events=1` before the surface saves its origin
(a terminal may start a fresh line for the mark, and the origin must follow
it), `OSC 133;C` before a command's output and `OSC 133;D;<status>` after it.
A supporting terminal reports a click on the marked prompt as an SGR press in
absolute coordinates. The backend resolves it to a surface cell by reading the
origin's screen position back with one cursor-position query, inside a
synchronized update, and inverting the same stream layout it emitted; each
frame records which parts of the surface respond to a click
(`crates/fshell-repl/src/ftui/click.rs`).

---

## security & sandboxing

fshell enforces two independent layers of security:

1. **capability-based authorization**: scripts running in `--strict` mode cannot access the filesystem or network unless wrapped in explicit `with caps(...) { ... }` blocks.
2. **subprocess sandboxing (`fshell-sandbox`)**: external commands can be restricted to designated read/write directories and denied network access via OS kernels (Landlock/SBPL).
3. **destructive command confirmation**: dangerous commands (`rm -rf /`, formatting root devices, raw block writes) trigger an interactive confirmation prompt before dispatching.

---

## performance architecture

- **$O(1)$ property access**: `Ustr` string interning ensures map lookups avoid repeated string hashing.
- **zero-copy streaming**: `Arc<Val>` payloads move across tokio channel buffers without cloning underlying heap structures.
- **AST caching**: sourced scripts cache parsed AST representations keyed by path mtime and content hash (`AstCache`), avoiding repeated lexical parsing.
- **release compilation profile**: the release binary compiles with fat LTO, `codegen-units = 1`, stripped symbols, and `panic = "abort"` for minimal startup latency and optimal cache locality.
