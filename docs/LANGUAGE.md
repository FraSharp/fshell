# fshell language reference

fshell (`fsh`) is a structured-data shell with a rust-like scripting language and a polyglot posix engine.

this document is the definitive language reference for `.fsh` syntax, expressions, statements, types, pipelines, and evaluation semantics.
The executable native-language smoke baseline is documented in [FSH-LANGUAGE-BASELINE.md](FSH-LANGUAGE-BASELINE.md).

---

## table of contents

- [lexical structure](#lexical-structure)
  - [comments](#comments)
  - [identifiers & keywords](#identifiers--keywords)
  - [bare words & paths](#bare-words--paths)
- [type system (`Val`)](#type-system-val)
  - [runtime representation](#runtime-representation)
  - [type variants](#type-variants)
  - [structural & gradual type constraints](#structural--gradual-type-constraints)
- [literals & data structures](#literals--data-structures)
  - [primitives](#primitives)
  - [strings & interpolation](#strings--interpolation)
  - [ansi-c quoting](#ansi-c-quoting)
  - [multi-line strings & heredocs](#multi-line-strings--heredocs)
  - [lists & maps](#lists--maps)
  - [brace expansion](#brace-expansion)
- [operators & expressions](#operators--expressions)
  - [arithmetic & binary operators](#arithmetic--binary-operators)
  - [logical & unary operators](#logical--unary-operators)
  - [regex matching](#regex-matching)
  - [member access](#member-access)
  - [inline pipelines & command substitution](#inline-pipelines--command-substitution)
  - [arithmetic expansion](#arithmetic-expansion)
  - [process substitution](#process-substitution)
  - [parameter expansion & modifiers](#parameter-expansion--modifiers)
- [statements & bindings](#statements--bindings)
  - [variable declarations (`let`, `local`)](#variable-declarations-let-local)
  - [special variables](#special-variables)
  - [assignment & compound updates](#assignment--compound-updates)
  - [inline environment variables](#inline-environment-variables)
  - [statement chaining (`&&`, `||`, `;`) & background (`&`)](#statement-chaining-----and-background-)
- [functions & signatures](#functions--signatures)
  - [definition syntax](#definition-syntax)
  - [parameter type constraints](#parameter-type-constraints)
  - [return values & scoping](#return-values--scoping)
- [control flow](#control-flow)
  - [`if` / `else`](#if--else)
  - [`while` loops](#while-loops)
  - [`for` loops](#for-loops)
  - [`break` and `continue`](#break-and-continue)
  - [`return` and `exit`](#return-and-exit)
- [pattern matching (`match`)](#pattern-matching-match)
- [error handling (`try` / `catch` / `finally`)](#error-handling-try--catch--finally)
- [posix blocks & interop](#posix-blocks--interop)
  - [inline blocks (`sh { ... }`)](#inline-blocks-sh---)
  - [`source` and `source --bash`](#source-and-source---bash)
- [pipelines & stream processing](#pipelines--stream-processing)
  - [pipeline keywords vs external commands](#pipeline-keywords-vs-external-commands)
  - [built-in stages (`filter`, `map`, `sort`, `mark`, `count`, `limit`, `traverse`)](#built-in-stages)
  - [redirections, heredocs, and here-strings](#redirections-heredocs-and-here-strings)
  - [boundary serialization operators (`@json`, `@yaml`, `@msgpack`, etc.)](#boundary-serialization-operators)
- [reactive streams & periodic tasks](#reactive-streams--periodic-tasks)
  - [reactive cells (`$=`)](#reactive-cells-)
  - [`every` loops](#every-loops)
- [security, capabilities & signal hooks](#security-capabilities--signal-hooks)
  - [scoped capabilities (`with caps(...) { ... }`)](#scoped-capabilities-with-capstext---)
  - [`unsafe` blocks](#unsafe-blocks)
  - [signal hooks (`on <signal> { ... }`)](#signal-hooks-on-signal----)

---

## lexical structure

### comments

line comments start with `#` and continue to the end of the line:

```fsh
# standard line comment
let workers = 8 # inline comment
```

shebang lines (`#!/usr/bin/env fsh`) at the beginning of a script file are stripped automatically.

### identifiers & keywords

identifiers begin with an ascii letter or underscore, followed by letters, digits, or underscores:

```fsh
count, _tmp, worker_id, totalRows
```

reserved statement keywords:
```fsh
let local fn match try catch finally with caps unsafe break continue return for in while if else exit on source sh posix bash every
```

reserved pipeline keywords:
```fsh
filter map sort mark count limit traverse
```

> [!NOTE]
> if a reserved pipeline keyword is immediately followed by a flag starting with `-` (e.g. `sort -n` or `map -x`), the parser treats it as an external command call rather than the built-in fsh pipeline stage.

### bare words & paths

to preserve shell ergonomics, unquoted command arguments, file paths, and environment variable references are parsed as string expressions:

```fsh
cd /usr/local/bin
git status -s
cat ./config/app.toml
```

paths beginning with `~` are expanded against the user's home directory.

a command's list or record operand is not a word: pass it as a parenthesised expression, as in `sort ([3, 1, 2])`.

---

## type system (`Val`)

fshell uses a gradual type system centered on the `Val` enum (`crates/fshell-core/src/val.rs`). values flow through the evaluator and pipeline stages as `Arc<Val>` instances.

### runtime representation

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
    ObjectGraph { root: NodeId, graph: Arc<GraphStorage> },
    Capability(ResourceHandle),
    ReactiveStream(tokio::sync::watch::Receiver<Vec<Val>>),
}
```

- **`Val::Map`**: uses `FxIndexMap<Ustr, Val>`, pairing order preservation with `Ustr` interned string keys. looking up a key like `record.size` across 100,000 items is an $O(1)$ pointer comparison instead of string hashing.
- **`Val::Float`**: supports `NaN`, `inf`, `-inf`. `NaN == NaN` evaluates to `true` for equality consistency.
- **`Val::ObjectGraph`**: represents directed graphs of nodes and edge properties, traversed with the `traverse` pipeline stage.

### type variants

| type name | example literal | description |
|---|---|---|
| `Null` | `null` | absence of a value |
| `Bool` | `true`, `false` | boolean truth value |
| `Int` | `42`, `-10`, `0xFF` | 64-bit signed integer (`i64`) |
| `Float` | `3.14`, `-0.05` | 64-bit floating point (`f64`) |
| `String` | `"hello"`, `'world'` | utf-8 string |
| `List` | `[1, 2, 3]` | ordered array of `Val` |
| `Map` | `{ id: 1, name: "root" }` | ordered dictionary with interned `Ustr` keys |
| `DateTime` | internal / pipeline | utc timestamp from chrono |
| `Blob` | internal / binary streams | raw byte buffer (`Vec<u8>`) |
| `ObjectGraph` | internal / graph queries | directed graph storage |
| `Capability` | `process.spawn`, `net.all` | capability token for security sandbox |
| `ReactiveStream` | internal (`$=`) | dynamic tokio watch stream of values |

### structural & gradual type constraints

function parameters can be unconstrained (`Any`), constrained to a primitive type name, or constrained to a structural map layout:

```fsh
# primitive constraint
fn format_id(id: Int) -> String {
    return "id: {id}"
}

# structural constraint
fn process_file(entry: { name: String, size: Int, .. }) {
    echo "{entry.name} ({entry.size} bytes)"
}
```

the `..` inside a structural pattern allows extra fields (open struct). omitting `..` strictly rejects any map with undeclared fields.

---

## literals & data structures

### primitives

```fsh
let a = null
let b = true
let c = 100_000
let d = 3.14159
```

### strings & interpolation

double-quoted strings support variable and expression interpolation via `{...}`:

```fsh
let user = "antigravity"
let port = 8080
let url = "http://{user}@localhost:{port}/api"
```

literal braces inside double quotes can be escaped with backslashes: `"\{not interpolated\}"`.
backslash escapes also apply to `\"`, `\\`, `\$`, and line continuations (`\` + newline). all
other backslash sequences (`\n`, `\t`, `\.`, `\d`, etc.) are preserved verbatim so scripts,
regexes, and arguments passed to external utilities (e.g. `python3 -c "print('\n'.join(...))"`,
`grep "\d+"`) reach subprocesses unaltered. For C-style escape sequences, use ANSI-C quoting (`$'...'`).

single-quoted strings are raw and do not perform interpolation:

```fsh
let raw = 'literal {no_interp} string'
```

### backslash escapes in words

a backslash quotes the next character in an unquoted word. fsh recognises a
small set of *structural* escapes and preserves every other one verbatim:

| input | argument text | rule |
|-------|---------------|------|
| `\ ` (backslash space) | ` ` | the space stays inside the word |
| `\;` `\|` `\&` `\<` `\>` `\(` `\)` `\{` `\}` `\[` `\]` | the bare character | shell syntax characters lose the backslash before reaching argv, so `find` receives a literal `;` terminator |
| `\` + newline | removed | line continuation |
| anything else — `\*`, `\.`, `\d` | `\` *and* the character | unknown escapes are kept intact, so an unquoted regex such as `\.rs$` reaches `grep` unaltered |

escaping also decides what is data and what is pattern: a backslash-escaped
metacharacter never globs, just as a quoted one never does. `\*.rs`, `'*.rs'`
and `"*.rs"` are all literal.

> [!IMPORTANT]
> the last rule is a deliberate divergence from POSIX shells, which drop the
> backslash before **every** escaped character. Native fsh therefore gives
> `\*.rs` the text `\*.rs` where `bash` gives `*.rs`. Both are literal — the
> difference is the *value*, not whether it globs. The divergence is pinned by
> the `compatibility_native_words::escaped_glob_is_not_expanded` specification.
>
> this is **one** rule, not a per-character policy: either fsh keeps unknown
> escapes intact (today) or it strips the backslash for every metacharacter and
> the value of `\*`, `\?`, `\[`, `\{` … changes together. Changing it is a
> language decision, not a compatibility patch.

### ansi-c quoting

strings prefixed with `$'...'` interpret c-style escape sequences (`\n`, `\t`, `\r`, `\xHH`, `\uXXXX`):

```fsh
let greeting = $'hello\tworld\n'
```

### multi-line strings & heredocs

triple-quoted strings (`"""..."""` or `'''...'''`) preserve newlines and support dedenting:

```fsh
let query = """
    select pid, command, cpu
    from processes
    where cpu > 50.0
"""
```

heredocs feed multi-line text into a command or pipeline:

```fsh
cat <<EOF
server: 127.0.0.1
port: $port
EOF
```

- `<<EOF`: multi-line string with `$` interpolation.
- `<<'EOF'`: raw multi-line string (no interpolation).
- `<<-EOF`: strips leading tab characters from each line.
- the body is data: indentation and the trailing newline are preserved exactly.
  quoting changes expansion only; `<<-` strips tabs whether the delimiter is
  quoted or not.
- the delimiter is one word after quote removal — `E.O.F`, `E"O"F` and `E\OF` all name `E.O.F`, and any quoted part suppresses interpolation. its terminator line must be exactly that word; only `<<-` ignores leading tabs.

> [!NOTE]
> triple-quoted strings and heredocs are raw *text* bodies: they expand
> `$var`, `${var:modifier}`, `$@`/`$#`/`$?`, `$(...)` and `$((...))`, but a bare
> `{...}` stays literal so JSON, nginx and SQL content is not mangled. Use a
> double-quoted string when you want `{expr}` interpolation.

here-strings (`<<<`) feed a single expanded string into standard input:

```fsh
grep "pattern" <<< "{config_payload}"
```

### lists & maps

```fsh
# list literal
let ports = [80, 443, 8080, 8443]

# map literal
let server = {
    host: "127.0.0.1",
    port: 8080,
    active: true,
}

# access
let p = server.port
```

### brace expansion

brace expansions expand strings cartesian-style or across numeric ranges:

```fsh
echo file_{a,b,c}.txt      # file_a.txt file_b.txt file_c.txt
echo {1..5}                # 1 2 3 4 5
```

in `for` loops, brace ranges yield numeric sequences:

```fsh
for i in {1..5} {
    echo "step {i}"
}
```

---

## operators & expressions

### arithmetic & binary operators

```fsh
let sum  = 10 + 5
let diff = 10 - 5
let prod = 10 * 5
let quot = 10 / 5
```

comparisons evaluate to `Val::Bool`:

| operator | description | example |
|---|---|---|
| `==` | equality (`Int`/`Float` compare numerically) | `status == 200` |
| `!=` | inequality | `status != 404` |
| `<` | less than | `cpu < 20.0` |
| `<=` | less than or equal | `retries <= 3` |
| `>` | greater than | `mem > 1024` |
| `>=` | greater than or equal | `load >= 1.0` |

comparisons do not chain: `a < b < c` and `a == b == c` are parse errors, so group one side with parentheses. a bare `<` or `>` after a complete comparison is therefore a redirection, as after any command: `filter size > 1024 > big.ndjson` writes the matching records to `big.ndjson`, and `filter status == 500 < log.ndjson` reads them from `log.ndjson`.

### logical & unary operators

```fsh
let ok = !false && (cpu < 80.0 or mem < 90.0)
```

- `!expr`: unary boolean negation.
- `and` / `&&`: logical and (short-circuiting).
- `or` / `||`: logical or (short-circuiting).

> [!NOTE]
> inside an expression (a right-hand side, `if`/`while` condition, `filter`
> predicate, ...) `&&`/`||` are boolean operators. At statement level they chain
> commands on the previous command's exit status, as in a normal shell:
> `cargo test && echo passed`.
>
> `$?` (also `$status`) is the exit status of the last *completed* command. A
> command expands its own words before it runs, so the status can never be
> half-updated while a word is expanding: `false; echo "$?"` prints `1`, and
> `false; echo "$?"; echo "$?"` prints `1` then `0`, because the second `echo`
> reports the first one.

### regex matching

the `~` operator matches a string against a regular expression pattern:

```fsh
if filename ~ r"\.rs$" {
    echo "rust source file"
}
```

### member access

use dot notation (`.`) to access fields in `Val::Map`, traverse `Val::ObjectGraph`, or query capability namespaces:

```fsh
let user = { name: "alice", role: "admin" }
let username = user.name
```

if a pipeline stage returns a single-item list containing a map, member access automatically unwraps the record.

### inline pipelines & command substitution

fshell provides three syntax forms to capture pipeline output into a value:

1. **capture pipeline `$| ... |`**: returns the captured `Val` or `List` directly:
   ```fsh
   let pids = $| ps | filter cpu > 20.0 | map pid |
   ```
2. **command substitution `$( ... )`**: evaluates commands and captures *one*
   value:
   ```fsh
   let branch = $(git rev-parse --abbrev-ref HEAD)
   ```
   the body is a statement list, so a redirection, a command list (`;`), an
   and-or list (`&&`/`||`) and an assignment are all accepted
   (`$(cd "$dir" && pwd)`). text output becomes one string with its trailing
   newlines removed, as in posix (but never field-split); a single typed value
   (`$(1 + 2)`, a builtin's one result) is that value; several typed values
   are a list. use `$| … |` when you want the records themselves.

   while a command's words expand, `$?` keeps the status it had before the
   command; an assignment whose value ran substitutions takes the status of the
   last one, so `let out = $(cmd)` followed by `$?` checks `cmd`.
3. **backtick substitution `` `...` ``**: the posix spelling of `$( ... )`, with
   the same meaning in arguments, double quotes and here-documents:
   ```fsh
   let now = `date +%s`
   ```

### arithmetic expansion

arithmetic expansion evaluates shell arithmetic inside `$(( ... ))`, with the
same evaluator the posix engine uses: integers, the C operators (`%`, `<<`,
`&`, `?:`, `**`, assignment forms such as `+=`), bare variable names and
numeric strings (`let n = $(echo 5); $(( n + 1 ))`). `$var`, `${…}` and `$(…)`
inside expand first:

```fsh
let offset = 4
let next = $(( offset * 2 + 1 ))
```

### process substitution

connects the stream output or input of a pipeline to a file path argument:

- `<(pipeline)`: runs pipeline and passes a readable file path.
- `>(pipeline)`: runs pipeline and passes a writable file path.

```fsh
diff <(ps | filter cpu > 10.0 | @json) <(ps | filter mem > 10.0 | @json)
```

### parameter expansion & modifiers

fshell supports comprehensive parameter modifiers on `${var:...}` and `${var#...}`:

#### path & string transformations

| modifier | description | example (`path = "/usr/local/bin/fsh.tar.gz"`) | result |
|---|---|---|---|
| `${var:t}` | tail (basename) | `${path:t}` | `"fsh.tar.gz"` |
| `${var:h}` | head (dirname) | `${path:h}` | `"/usr/local/bin"` |
| `${var:r}` | root (remove last extension) | `${path:r}` | `"/usr/local/bin/fsh.tar"` |
| `${var:e}` | extension | `${path:e}` | `"gz"` |
| `${var:u}` | uppercase | `${user:u}` | `"ALICE"` |
| `${var:l}` | lowercase | `${user:l}` | `"alice"` |
| `${#var}` | string character length | `${#user}` | `5` |

#### substrings & defaults

```fsh
# substring: offset or offset:length
let sub = ${text:0:5}
let tail = ${text: -3}              # space after `:` = signed offset
let mid  = ${text: -3:2}

# `:-` is the POSIX default form (`${var:-N}` defaults to N, it is not a
# negative offset — write `${var: -N}` for that)
let host = ${HOST:-"127.0.0.1"}     # use default if unset or empty
let port = ${PORT:="8080"}          # assign default if unset or empty
let val  = ${CRITICAL:?"missing"}   # error if unset or empty
let alt  = ${DEBUG:+"verbose"}      # alternate value if set
```

#### pattern trims & replacements

```fsh
let f = "image.png.bak"
echo ${f%.bak}          # remove shortest suffix -> "image.png"
echo ${f%%.*}           # remove longest suffix  -> "image"

let p = "/a/b/c"
echo ${p#/a/}           # remove shortest prefix -> "b/c"
echo ${p##*/}           # remove longest prefix  -> "c"

let msg = "foo bar foo"
echo ${msg/foo/baz}     # replace first occurrence -> "baz bar foo"
echo ${msg//foo/baz}    # replace all occurrences  -> "baz bar baz"
```

---

## statements & bindings

### variable declarations (`let`, `local`)

```fsh
# global / script-scoped binding
let max_retries = 3

# local binding (scoped to function or block)
local temp_count = 0

# declarations may pin the type; the bound value is checked against it
let port: Int = 8080
let cfg: { host: String, port: Int, .. } = load_config()
```

`let` defines or re-binds a variable. if a local variable exists with that name, `let` updates the local scope; otherwise it updates the environment scope.

a type annotation accepts a primitive name (`Int`, `Float`, `String`, `Bool`, `List`,
`Map`, `Blob`, ...) or a structural map layout (`{ host: String, port: Int, .. }`,
where `..` allows extra fields). a value that does not satisfy its constraint fails
the declaration with a type-constraint error; `null` satisfies every constraint.

`env` is the shell's environment as a map (`$env.HOME`). it cannot be bound with `let` or assigned; `export NAME=value` changes one of its variables.

### the last result (`_`)

`_` holds the value of the last statement that produced one: a `let` or assignment binds it, and an expression statement binds it. In the interactive shell the records the previous command displayed are held the same way, so a listing can be re-sliced without running the command again.

```fsh
let rows = du -s | sort size desc
$_ | map path size | limit 5      # `$rows` and `$_` are the same list

1 + 2                             # `$_` is now 3
```

a command that emits bytes (an external program, `cat`) and one whose result is empty leave `_` unchanged, so `_` names the last result rather than the last command. `_` is a shell variable, not an exported one. the interactive shell also keeps the results before the last one; `out` reaches them (see `docs/BUILTINS.md`).

### special variables

the shell computes these on every read, in both engines. they take precedence over a binding of the same name.

| variable | value |
|---|---|
| `RANDOM` | a pseudo-random integer in `0..=32767`, from a generator seeded per shell; not for secrets |
| `SECONDS` | whole seconds since the shell started |
| `EPOCHSECONDS` | whole seconds since the Unix epoch |
| `EPOCHREALTIME` | seconds since the Unix epoch, as a float |
| `FSHPID` | this shell's process ID |
| `COLUMNS`, `LINES` | the terminal's size, unset when there is no terminal |
| `HOSTNAME` | the environment's `HOSTNAME`, or the system's own name |
| `OSTYPE` | `macos` or `linux` |
| `TERM` | the environment's `TERM` |

### assignment & compound updates

```fsh
# re-assignment (fails if variable is not declared)
max_retries = 5

# compound assignment operators
max_retries += 1
max_retries -= 2
max_retries *= 3
max_retries /= 2
```

### inline environment variables

commands can be prefixed with inline environment variable assignments without polluting the caller's environment:

```fsh
RUST_LOG=debug cargo build
PORT=3000 node server.js
```

### statement chaining (`&&`, `||`, `;`) & background (`&`)

```fsh
# sequential execution
cargo build; cargo test

# conditional chaining
cargo test && echo "tests passed" || echo "tests failed"

# background execution
long_running_job &
```

`;` must separate two statements: a stray or doubled separator (`echo a; ; echo b`, `echo a &; echo b`) is a syntax error, as it is in bash and dash.

---

## functions & signatures

### definition syntax

functions can be declared with standard parenthesized parameters or bare parameter lists:

```fsh
# parenthesized syntax with return type
fn calculate_load(cpu: Float, mem: Float) -> Float {
    return (cpu + mem) / 2.0
}

# bare parameter syntax
fn deploy target env {
    echo "deploying {target} to {env}"
}
```

a function name is one word: `fn git log { ... }` declares `git` with a parameter named `log`, not a command named `git log`.

### parameter type constraints

constraints validate arguments at call time:

```fsh
fn start_service(cfg: { host: String, port: Int, .. }) {
    echo "starting service at {cfg.host}:{cfg.port}"
}
```

### return values & scoping

- `return <expr>` stops function execution and returns the given `Val`.
- otherwise a function returns the value of its last expression; a function
  whose body has no value expression returns `Val::Null`.
- a function's exit status is its last command's, exactly as at the top level,
  so `$?` after a call reflects what the body last ran.
- the returned value is not printed by a bare call; only a call whose result is
  used (`let x = f $a`, `x = f($a)`, `(f 3) + 1`) receives it, as the value
  itself. the body's own command output is unaffected: it is printed as for a
  bare call. to capture a function's output instead, use `$| f |` (output
  records, then the value) or `$(f)`.
- calls are arity-checked: passing the wrong number of arguments is an error.
- a declared return type (`-> T`) is validated against the returned value.
- functions execute in their own local scope (`local_vars`), which is linked to the enclosing scope: parameters stay visible inside loop bodies and pipeline stages, and updating a parameter inside a block remains visible after it.

---

## control flow

### `if` / `else`

`if` branches on boolean values:

```fsh
if cpu > 80.0 {
    echo "high cpu usage: {cpu}%"
} else if cpu > 50.0 {
    echo "moderate cpu usage: {cpu}%"
} else {
    echo "normal cpu usage"
}
```

`if` is also an expression, so a branch value can be bound directly:

```fsh
let label = if $ready { "up" } else { "down" }
```

a `return`, `break`, `continue` or `exit` inside an `if` leaves the enclosing
function or loop the same way whether the `if` is a statement or an expression.
it is never swallowed by the conditional, including when the `if` is nested
inside a larger expression.

### `while` loops

```fsh
let counter = 0
while counter < 5 {
    echo "counter = {counter}"
    counter += 1
}
```

### `for` loops

`for` iterates over `Val::List`, character strings, or brace expansion ranges:

```fsh
let servers = ["srv-1", "srv-2", "srv-3"]

for server in servers {
    echo "pinging {server}..."
}

for i in {1..3} {
    echo "attempt {i}"
}
```

### `break` and `continue`

- `break`: terminates the innermost `for` or `while` loop.
- `continue`: skips to the next iteration.

### `return` and `exit`

- `return [expr]`: exits the current function frame.
- `exit [code]`: terminates the script or shell process with the specified integer status code (defaults to `0`).

---

## pattern matching (`match`)

the `match` statement performs structural pattern matching against values:

```fsh
match response {
    { status: 200, data: d, .. } => {
        echo "success: {d}"
    }
    { status: 404, .. } => {
        echo "not found"
    }
    { status: s, error: e, .. } => {
        echo "error {s}: {e}"
    }
    _ => {
        echo "unhandled response"
    }
}
```

supported pattern types:
- wildcard: `_`
- binding: `d` (any bare identifier captures the matched value; string
  literals must be quoted)
- literal: `null`, `true`, `false`, `42`, `"ready"`
- structural map: `{ field: pattern, .. }`

---

## error handling (`try` / `catch` / `finally`)

fshell captures failures as a `Diagnostic` (unified taxonomy `FSH-*-###` in `fshell-core`). `try` / `catch` blocks populate the catch binding with the diagnostic record:

```fsh
try {
    let port: Int = "8080"
} catch |err| {
    echo "failed [{err.code}]: {err.message}"
}
```

only an *engine* error is caught: a command that fails, such as `cat` on a
missing file, is a command failure and leaves `$?` set instead (see below).
`try --status` also catches a command failure, with no report, and hands its
diagnostic to the catch binding:

```fsh
try --status {
    cd /missing
} catch |err| {
    echo "cd failed with {err.status}"
}
```

the catch variable contains `schema_version`, `code`, `name`, `category`, `severity`, `class`, `status`, `message`, `labels`, `notes`, `help`, `suggestions`, `fixes`, `fix`, `docs_url` and `rendered` (the text the shell would have printed), and is scoped to the catch block (it does not leak into the surrounding scope). `$?` after the catch is the catch body's last statement, or 0 when it is empty; the caught status is in `err.status`. control flow (`Flow { Break, Continue, Return, Exit, Interrupted }`) is not an error and passes through `try` / `catch` transparently; a condition that is false (status 1, no diagnostic) never renders an error line and drives `&&`/`||` and `$?`.

a `finally` body runs on every way out of the `try` body: normal completion, `return`, `exit`, `errexit`, an engine error, a caught command failure, and Ctrl+C. without an interrupt, a control transfer in `finally` wins, and a failure there becomes the cause of the original failure (or the result when the body succeeded). during an interrupt, cleanup runs but cannot replace the outcome: `return`/`exit`/`break`/`continue` are ignored, and 130 stands. a second Ctrl+C aborts cleanup immediately.

```fsh
try {
    write_report()
} catch |err| {
    echo "failed: {err.message}"
} finally {
    cleanup()
}
```

a `try` may have a `catch`, a `finally`, or both.

Ctrl+C during a script is not an error and no `catch` clause can swallow it: it is `Flow::Interrupted`, it gives the shell status 130, and only `finally` sees it. the REPL keeps running with `$?` set to 130.

### `$last_error`

`$last_error` (also `$err`) is a reserved, read-only variable that holds the record of the last foreground diagnostic whose effective severity is `error` or higher. Warnings never replace it, and neither does a diagnostic a policy silenced. the record has the same shape as the catch binding, and `explain` renders the diagnostic itself, with its source snippet.

### command failures vs engine errors

a failing *command* is not a failing *engine*, and the two behave differently:

- an **engine error** (a type error, an unresolvable path, a denied capability) aborts the statement and is what `try` / `catch` captures;
- a **command failure** is reported and the script continues with the command's status. `nosuchcmd` is the clearest case: it prints the diagnostic and leaves `$?` at `127`, so `nosuchcmd; echo $?` prints `127`, `nosuchcmd && ...` short-circuits, `nosuchcmd || ...` runs, and `set -e` still stops the script.

this is the shell rule that a command's outcome is data (`$?`), while only the engine's own failures unwind.

the statuses a command-level failure leaves behind follow posix:

| failure | status |
| --- | --- |
| command not found | `127` |
| found but not executable (or its interpreter is missing) | `126` |
| a redirection that cannot be performed (missing input file, unwritable destination) | `1` |
| a builtin that fails on the world it acted on (missing file, bad argument, network) | `1`, or `2` for a usage error |

builtins are commands like any other: `cd /missing 2>/dev/null || echo none`
works, and a builtin's output before it failed still flows down the pipeline.
what unwinds the script is an error in the *language* — syntax, an unknown
name, a type mismatch, division by zero, `${x:?}`, a capability denial — since
no status could describe it.

a stage records its own outcome — status and failure class — in the pipeline's own ledger, which is what the statement finalizer reads. two consequences are worth knowing:

- **redirection moves text, never the failure.** `nosuchcmd 2>/dev/null` silences the message and still leaves `$?` at `127`. the shell's *own* fatal report is not a command's diagnostic and is not suppressible.
- **`pipefail` sees every stage.** a pipeline's status is its last command's, or, with `pipefail`, the rightmost command that failed — so `false | true` is `0` and, with `pipefail`, `1`.

---

## native vs posix: where they deliberately differ

the two engines are not meant to behave identically, and these are the places where the difference is a decision rather than a bug. in each case POSIX owns the compatibility semantics, and the engine that runs a line decides which column applies. an interactive line is native-first: the shell keeps its typed values and in-process commands, and diverts only a construct native cannot give POSIX meaning. a script or `-c` is compatibility-first: the shell owns expansion, splitting and control flow, exactly as it does for the shell scripts it replaces. `--posix`, `sh { ... }` and POSIX scripts always take the right-hand column.

| | native | posix |
| --- | --- | --- |
| unquoted `$var` / `$(...)` | one typed value, never split | field-split per `IFS` |
| a `List` value | travels as one value (`"$l"` and `$l` agree) | no lists; text splits |
| bare `true` / `false` | `Bool` values | utility commands reading `true`/`false` from `PATH` |

so `argvdump $BAR` with `BAR="a b"` is one argument in native and two under POSIX, and `true | cat` emits the value `true` in native while POSIX runs the command and emits nothing. if you need splitting in a native script, be explicit: iterate the list, or format it, rather than relying on a word-level split that would make a typed pipeline stringly.

inside native code, interpolation of a structured value is still the canonical native text form; requesting JSON is explicit (`@json`). at a process or file boundary, a map is rendered as a JSON object and a list as newline-separated elements, never as the tagged serde encoding.

---

## posix blocks & interop

fshell integrates a polyglot posix engine (`fshell-posix`). native fsh is the host language: POSIX code runs through `sh { ... }`, `source --bash`, `--posix`, or a POSIX shebang. auto mode has two policies, one for each kind of input:

- **interactive**: the native parser runs first. input it accepts stays native, except for a construct native cannot give POSIX meaning (`$@`/`$*`, `~user`, a bare `exec` with a redirection), which is diverted before anything executes; input the native parser rejects runs on the POSIX engine when it is valid shell.
- **script or `-c`**: compatibility-first. input the shell grammar accepts runs on the POSIX engine, so expansion, splitting and control flow match the shell; only input the shell grammar rejects (or a command only fsh provides: `intent`, `config`, `json`, …, or a shell command with a flag only fsh's specification declares: `export -U`) stays native.

either way, input that contains a native-only construct (`let`, `fn`, `match`, `sh { ... }`, …) is never reinterpreted as POSIX, even where a POSIX parser would accept the same words as command names. `--native` and `--posix` override both policies.

native syntax is a typed extension, not a replacement for POSIX word rules. a native command word keeps native argument semantics (typed values, no implicit splitting or globbing); when a native script needs the shell's expansion rules, make the boundary explicit with `sh { ... }`, `source --bash`, or a POSIX script file.

### inline blocks (`sh { ... }`)

embed posix syntax directly inside `.fsh` scripts without spawning external shell processes:

```fsh
let target = "build"

sh {
    if [ -d "$target" ]; then
        echo "target exists"
    fi

    export BUILD_DIR="$target"
    for item in "$BUILD_DIR"/*; do
        [ -f "$item" ] && echo "file: $item"
    done
}
```

the block executes in-process via `fshell-posix` against the live `Env`. variables defined in the enclosing fshell environment are shared directly with the block, and changes to variables inside the block update the shell environment.

the block boundary is found with posix lexical rules: quotes, backticks, comments, `${...}`, `$((...))` and here-documents all hide or consume braces that do not close the block. a here-document body may live inside the block, and `sh { cat <<EOF }` may place the body after the closing brace as long as the brace ends its line; the bodies are then appended to the posix source exactly as a posix shell reads them.

### `source` and `source --bash`

```fsh
# source an fsh script
source ./lib/helpers.fsh

# source a posix / bash script (e.g. python virtualenv activate)
source --bash .venv/bin/activate
```

when sourcing files, fshell inspects the shebang. a POSIX/Bash shebang routes through the POSIX engine; a file without one is parsed as fsh source and follows the script policy, so shell syntax inside it runs on the POSIX engine. `source --bash` forces the shell engine. a function the sourced file defines is called like any other command: it prints to the terminal, feeds the next pipeline stage (`my_fn | cat`, `my_fn | count`) and honours a redirection (`my_fn > out`).

---

## pipelines & stream processing

data flows through pipelines as an asynchronous stream of `Arc<Val>` items across tokio channels.

### pipeline keywords vs external commands

every built-in pipeline stage is a first-class language keyword:

```fsh
ps | filter cpu > 50.0 | map pid command | sort cpu desc | limit 5
```

if a command name matches a reserved stage keyword but starts with a command flag (e.g. `sort -n -k 2`), the parser automatically delegates to external process execution.

### built-in stages

#### `filter`
evaluates a boolean expression against each incoming map or value:
```fsh
ls | filter size > 1048576 and name ~ r"\.log$"
```

a bare word in the condition names a field of the record, or a variable when no field has that name; text is quoted (`ls | filter type == "dir"`). a record without a field the condition names is dropped, and when the producer declares its fields, a name that is neither one of them nor a variable is an error before the pipeline runs ([fields checked before running](PIPELINES.md#fields-checked-before-running)).

#### `map`
projects specific columns or transformed fields:
```fsh
ps | map pid command cpu
```

#### `sort`
sorts records by column name in ascending or descending order:
```fsh
ls | sort size desc
ls | sort name asc
```
a record that does not carry the field is refused (`FSH-PIPE-007`), naming the field and the record, rather than ordered as if its field were `null`; a field present with the value `null` sorts before every other value.

#### `grep`
`grep` is a registered native builtin, not a reserved pipeline keyword. It searches files or filters pipeline text/records using Rust regular expressions; `-F` selects literal matching and invalid expressions are errors:
```fsh
grep "search"                       # terminal stdin: recursively search cwd
grep -n "ERROR 500" server.log       # explicit file: search only this file
grep --stdin "search"               # explicitly read terminal input
cat server.log | grep -F "ERROR 500"
ff --paths name = "*.rs"
```
With no file paths and stdin connected to a terminal, native `grep` recursively searches the current directory, like `grep -r <pattern> .`. Piped or redirected stdin is filtered instead; even an empty pipeline never falls back to searching files. `--stdin` forces stdin filtering at a terminal and cannot be combined with file paths. Explicit files retain ordinary file-search behavior; explicit directories still require `-r` or `-R`.

File searches print ordinary grep text at the terminal and emit match records (`file`, `line`, `offset`, `text`, `matched`) into pipelines or captures. Stream filtering preserves matching records and searches textual leaf values, not map keys. `-c` counts without constructing match records; `-q` stops after a match. Exit statuses are 0 for matches, 1 for no matches, and 2 for utility errors. Recursive `-r` searches respect root-local ignore rules and prune hidden directories; use `--no-ignore` / `--hidden` to override. POSIX mode retains the external utility's syntax and behavior.

#### `mark`
adds visual terminal highlighting or markers to matched rows while passing all records downstream:
```fsh
cat server.log | mark "WARN"
```

#### `count`
aggregates and emits the total count of incoming stream records as an integer `Val::Int`:
```fsh
ls | filter size == 0 | count
```

#### `limit`
restricts the stream to the first `N` elements:
```fsh
ls | sort size desc | limit 10
```

#### `traverse`
traverses directed graph edges on `Val::ObjectGraph` records:
```fsh
service_graph | traverse "depends_on"
```

> [!NOTE]
> the language has no constructor for an `ObjectGraph` yet, so this stage is
> reserved for values produced by the engine's own graph queries.

### redirections, heredocs, and here-strings

| syntax | description |
|---|---|
| `> file` / `1> file` | redirect standard output to file (overwrite) |
| `>> file` / `1>> file` | redirect standard output to file (append) |
| `2> file` | redirect standard error to file |
| `&> file` / `>& file` | redirect both stdout and stderr to file |
| `2>&1` | redirect stderr file descriptor to stdout |
| `1>&2` | redirect stdout file descriptor to stderr |
| `0< file` / `< file` | redirect standard input from file |
| `<<EOF ... EOF` | heredoc input stream |
| `<<< "text"` | here-string input stream |

Redirections are applied left-to-right within their pipeline segment. Thus
`cmd > file 2>&1` sends stdout and stderr to `file`, while `cmd 2>&1 > file`
sends stdout to `file` and leaves stderr on the original stdout route. A
redirection before a pipe belongs to the segment on its left; a redirection
after a pipe belongs to the segment on its right.

A redirection that writes to a file first records what the file held, for
`undo` to put back (see `docs/BUILTINS.md`). Lines typed at the prompt and `-c`
commands are recorded; scripts are not.

### boundary serialization operators

when passing structured `Val` streams to external unix tools or formatting output for users, append a boundary serialization operator:

```fsh
# output json array
ps | filter cpu > 10.0 | @json

# output yaml document
ls | limit 3 | @yaml

# render terminal tables or bar charts
ps | sort cpu desc | limit 5 | @table
ps | map command cpu | @bar
```

supported formats:
- `@json`: formatted or compact json
- `@yaml`: yaml document stream
- `@msgpack`: binary messagepack encoding
- `@text`: raw plain text extraction
- `@csv`: comma-separated values
- `@table`: a table of the records framed by `|`, as text
- `@bar`: terminal horizontal bar chart
- `@inspect`: the interactive table inspector at a terminal (see `docs/WIDGETS.md`), a table elsewhere

---

## reactive streams & periodic tasks

### reactive cells (`$=`)

reactive cells declare live computational cells that automatically update when dependencies or intervals change:

```fsh
# cell tied to a continuous pipeline
$= hot_processes = ps | filter cpu > 50.0

# cell polled periodically
$= disk_free = every 10s { df | filter mount == "/" | map available }
```

a declaration evaluates its cell once before it completes, so the next statement already reads a value, and a body that fails fails the declaration. reading `$hot_processes` anywhere in fshell evaluates to the latest live snapshot.

### `every` loops

the `every` statement executes a block periodically at a fixed duration (`s` seconds, `m` minutes, `h` hours):

```fsh
every 5s {
    clear
    ps | sort cpu desc | limit 10 | @table
}
```

the block is a loop body: its commands write their output and set `$?` as anywhere else, `continue` waits for the next tick and `break` ends the loop. each tick is announced on stderr, so stdout stays machine-readable. pressing `Ctrl+C` cleanly cancels an `every` loop.

---

## security, capabilities & signal hooks

### scoped capabilities (`with caps(...) { ... }`)

fshell features a fine-grained capability security model. scripts running under strict sandboxing can temporarily acquire privileges for a scoped block:

```fsh
with caps(net.all, process.spawn) {
    curl "https://api.github.com/status"
}
with caps("fs.read:/var/log") { cat /var/log/system.log }
```

an argument is a capability value, a list of them, or a capability tag as text; the tag grammar is in [SECURITY.md](SECURITY.md#tier-1-scoped-explicit-elevation-with-caps).

### `unsafe` blocks

bypasses the read-only query guard on reactive cells (it does not bypass capability or sandbox checks). `unsafe` is a block only before `{`; followed by anything else it is the `unsafe` command, which runs another command without kernel confinement (see [BUILTINS.md](BUILTINS.md)):

```fsh
unsafe {
    rm -rf /tmp/scratch_dir
}
```

### signal hooks (`on <signal> { ... }`)

register signal handlers and event callbacks using `on`:

```fsh
# inline block handler
on exit {
    echo "cleaning up temporary files..."
    rm -f /tmp/session.lock
}

# named function handler
fn handle_sigint {
    echo "aborted by user"
}
on sigint handle_sigint
```
