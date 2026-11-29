# fshell posix compatibility & polyglot engine

this document details fshell's polyglot execution engine, POSIX compliance substrate (`fshell-posix`), expansion mechanics, and environment interoperability.

---

## table of contents

- [overview](#overview)
- [polyglot substrate architecture](#polyglot-substrate-architecture)
  - [dual-stream runtime](#dual-stream-runtime)
  - [shared environment state](#shared-environment-state)
- [execution modes & dispatch](#execution-modes--dispatch)
  - [shebang auto-detection](#shebang-auto-detection)
  - [inline posix blocks (`sh`, `posix`, `bash`)](#inline-posix-blocks-sh-posix-bash)
  - [`source` and `source --bash`](#source-and-source---bash)
  - [cli posix mode (`fsh --posix`)](#cli-posix-mode-fsh---posix)
- [word expansion pipeline](#word-expansion-pipeline)
  - [phase 1: parameter, command & arithmetic expansion](#phase-1-parameter-command--arithmetic-expansion)
  - [phase 2: field splitting (`$IFS`)](#phase-2-field-splitting-ifs)
  - [phase 3: pathname expansion (globbing)](#phase-3-pathname-expansion-globbing)
  - [phase 4: quote removal](#phase-4-quote-removal)
- [c-style arithmetic engine](#c-style-arithmetic-engine)
- [built-in posix commands](#built-in-posix-commands)
  - [`test` / `[`](#test--)
  - [`eval`](#eval)
  - [`export` & `readonly`](#export--readonly)
  - [`set` & `shift`](#set--shift)
  - [special built-in errors](#special-built-in-errors)
  - [`read`](#read)
  - [`trap`](#trap)
  - [`.` / `source`](#--source)
  - [`type`, `command`, `exec`, `alias`](#type-command-exec-alias)
- [subshell isolation & control structures](#subshell-isolation--control-structures)
- [compatibility matrix](#compatibility-matrix)

---

## overview

fshell eliminates migration friction from legacy shells (`bash`, `sh`, `zsh`) via a dedicated in-process POSIX engine (`crates/fshell-posix`).

rather than spawning `/bin/sh` or `/bin/bash` child processes, fshell parses and interprets POSIX shell code directly inside the Rust engine, sharing environment variables, working directories, and capability policies without IPC serialization overhead.

---

## polyglot substrate architecture

POSIX compatibility cannot be achieved by naively translating POSIX syntax into native `.fsh` AST calls. POSIX shells rely on distinct execution semantics:
- dynamic `$IFS` field splitting after variable expansion
- exit-code truthiness ($0 = \text{true}$, non-zero $= \text{false}$)
- transactional subshell environment isolation `( ... )`
- dynamic code evaluation via `eval`
- integer-based file descriptor plumbing (`2>&1`, `3< file`)

to support both worlds cleanly, fshell uses a polyglot engine architecture:

```
┌────────────────────────────────────────────────────────────────┐
│                       Interactive CLI / Script                 │
│      (Auto-detects Shebang / `fsh --posix` / `sh { ... }`)      │
└────────────────┬──────────────────────────────┬────────────────┘
                 │                              │
     ┌───────────▼───────────┐      ┌───────────▼───────────┐
     │   fshell Native AST   │      │   fshell-posix AST    │
     │   (Typed Pipelines)   │      │   (POSIX.1-2024 /     │
     │   (Gradual Types)     │      │    Bash Extensions)   │
     └───────────┬───────────┘      └───────────┬───────────┘
                 │                              │
                 └───────────────┬──────────────┘
                                 │
                     ┌───────────▼───────────┐
                     │     fshell-engine     │
                     │  - Unified Env state  │
                     │  - Pipeline executor  │
                     │  - Dual-stream pipes  │
                     │  - Sandbox/Caps checks│
                     └───────────────────────┘
```

### dual-stream runtime

pipelines in `fshell-engine` natively handle dual-stream payloads:
- `PipelinePayload::Data(Arc<Val>)`: structured data flowing between native fsh stages.
- `PipelinePayload::Bytes(Vec<u8>)`: raw byte streams flowing between POSIX pipelines and external commands.

when POSIX commands feed into fsh stages (e.g. `sh { cat log; } | filter ...`), raw bytes are automatically line-buffered into `Val::String` items.

### shared environment state

the POSIX engine operates directly on the caller's `Env`:
- `$VAR = val` in POSIX writes to `env.vars`.
- `export VAR` synchronizes with the system environment map.
- POSIX functions register in `env.posix_fns`, separately from native functions in `env.fns`.
- Native pipeline values render as JSON objects (maps) or newline-separated elements (lists) when they cross a process or file boundary; the tagged serde form never leaves the shell.
- working directory changes (`cd`) update `env.pwd`.

---

## execution modes & dispatch

### shebang auto-detection

when executing a file via `fsh script` or `source script`, fshell inspects the file header:
- if the script starts with `#!/bin/sh`, `#!/bin/bash`, `#!/usr/bin/env sh`, or `#!/usr/bin/env bash`, it routes directly to `fshell-posix`.
- if the script starts with `#!/usr/bin/env fsh` or has no POSIX shebang, it parses as fsh source. scripts are compatibility-first: shell syntax still runs on `fshell-posix`, and native-only syntax (or a command that only fsh provides) stays native.
- a `#!/usr/bin/env fsh` script is native by intent, but its `sh { ... }` blocks still use the POSIX engine.

### inline posix blocks (`sh`, `posix`, `bash`)

embed POSIX shell scripts directly inside `.fsh` source files:

```fsh
let release_tag = "v1.2.0"

# inline posix block
sh {
    if [ -z "$release_tag" ]; then
        echo "missing release tag" >&2
        exit 1
    fi
    echo "packaging $release_tag"
}
```

`sh { ... }` executes in-process against the current `Env`.

### `source` and `source --bash`

sourcing external scripts (such as Python virtualenv activation scripts):

```fsh
# explicit bash evaluation
source --bash .venv/bin/activate

# auto-detected bash evaluation
source ~/.nvm/nvm.sh
```

modifications made by the sourced script (`PATH` updates, virtualenv variables, shell functions) persist in the parent fshell session.

### cli posix mode (`fsh --posix`)

launch `fsh` in strict POSIX compatibility mode:

```bash
# run inline posix command
fsh --posix -c 'for i in 1 2 3; do echo "item: $i"; done'

# execute posix script file
fsh --posix deploy.sh arg1 arg2
```

a command the engine cannot run keeps POSIX wording — `NAME: command not found`, or `PATH: No such file or directory` for a path — and exits 127. when `did_you_mean` is on and a name in the shell is near enough, the correction follows on a line of its own — ``help: did you mean `echo`?`` — and `--no-dym` silences it. the wording itself is unchanged either way.

### auto mode (default)

auto mode assigns each input to one engine instead of trying native first:

1. If the input contains a native-only construct, the native engine owns it. Native-only includes
   `let`, `fn`, `match`, `try`, `with caps`, `unsafe`, `every`, `on`, reactive `$=`, `sh { ... }`,
   native pipeline stages (`filter`, `map`, `count`, `limit`, `mark`, `traverse`, native `sort`),
   and boundary operators (`@json`, `@yaml`, …).
2. If any command word names a registered fsh builtin or function with no shell counterpart
   (`intent`, `config`, `json`, `csv`, `session`, `theme`, …), the native engine owns it.
3. If a shell command is invoked with a flag only its native specification declares (`export -U`),
   the native engine owns it: the POSIX builtin of the same name rejects that flag.
4. Otherwise, valid shell input runs on `fshell-posix`.
5. A POSIX compound command that stops before it closes is reported by the POSIX parser, which
   names the keyword the input is missing (``expected `done` ``), never as native syntax that asks
   the writer to rewrite a loop they only left open.
6. Input the shell grammar rejects but the native grammar accepts is native syntax (for example
   `for x in [1, 2] { ... }`).

This makes shared syntax predictable: an `echo`, assignment, loop, conditional, array, `[[ ]]`,
redirection or pipeline uses shell semantics regardless of what the native parser could also read.
`--native` and `--posix` remain explicit overrides.

external commands from both engines pass one preflight: destructive patterns, `ProcessSpawn`, and
network capabilities are checked before path lookup. A piped stage that reads `/dev/tty` stays in
the shell's foreground process group; only an interactive stage takes a new group and the terminal.
---

## word expansion pipeline

the `fshell-posix` expander (`crates/fshell-posix/src/expand.rs`) executes the standard 4-phase POSIX expansion algorithm:

```
Raw Word Tokens
      │
      ▼
[ Phase 1 ] ──▶ Parameter Expansion (`$VAR`, `${VAR:-def}`)
                Command Substitution (`$(cmd)`, `` `cmd` ``)
                Arithmetic Expansion (`$(( 1 + 2 ))`)
      │
      ▼
[ Phase 2 ] ──▶ Field Splitting (splits unquoted text by `$IFS` whitespace)
      │
      ▼
[ Phase 3 ] ──▶ Pathname Expansion (glob matching `*`, `?`, `[...]`)
      │
      ▼
[ Phase 4 ] ──▶ Quote Removal (strips unquoted `'`, `"`, `\`)
      │
      ▼
Final Argument List
```

### phase 1: parameter, command & arithmetic expansion

supports all POSIX parameter modifiers:
- `${var:-default}`: use default if unset/null
- `${var:=default}`: assign default if unset/null
- `${var:?error}`: error if unset/null
- `${var:+alternate}`: use alternate if set and not null
- `${#var}`: string length
- `${var#pattern}`, `${var##pattern}`: prefix removal (shortest / longest)
- `${var%pattern}`, `${var%%pattern}`: suffix removal (shortest / longest)
- `${var/pattern/repl}`, `${var//pattern/repl}`: string replacement

a `${…}` outside these forms — `${}`, `${name!x}`, an unclosed subscript — is a bad substitution, as bash and dash report it: fsh names the word the form is in, and a non-interactive shell ends there with status 1.

### phase 2: field splitting (`$IFS`)

unquoted expansion results are split into discrete argument words based on the characters in `$IFS` (defaults to space, tab, newline). quoted expansions (`"$VAR"`) bypass field splitting.

### phase 3: pathname expansion (globbing)

unquoted words containing `*`, `?`, or `[...]` are expanded against matching filesystem entries. if no matches are found, the literal pattern is preserved.

bracket expressions support negation (`[!a]`, `[^a]`), ranges (`[a-z]`) and POSIX character classes (`[[:alpha:]]`, `[[:digit:]]`, …). a pattern that ends in `/` names directories and keeps the separator (`echo d*/` → `d1/ d2/`). both engines match components with the same matcher (`fshell_core::shell_glob`), so a pattern means the same thing in native and POSIX code.

### phase 4: quote removal

all remaining quote characters (`'`, `"`) and escape backslashes not generated by expansions are removed before argument dispatch.

---

## c-style arithmetic engine

`fshell-posix` includes a full C-style integer arithmetic evaluator (`crates/fshell-posix/src/arithmetic.rs`):

```bash
sh {
    x=10
    y=$(( (x * 2) + 5 ))
    (( y += 3 ))
    echo "result: $y"   # result: 28
}
```

supported operators (ordered by precedence):
- unary: `+`, `-`, `~`, `!`, `++`, `--`
- multiplicative: `*`, `/`, `%`
- additive: `+`, `-`
- bitwise shift: `<<`, `>>`
- comparison: `<`, `<=`, `>`, `>=`
- equality: `==`, `!=`
- bitwise AND: `&`
- bitwise XOR: `^`
- bitwise OR: `|`
- logical AND: `&&`
- logical OR: `||`
- ternary conditional: `cond ? expr1 : expr2`
- assignment: `=`, `+=`, `-=`, `*=`, `/=`, `%=`, `<<=`, `>>=`, `&=`, `^=`, `|=`

---

## built-in posix commands

`fshell-posix` executes standard shell builtins in-process:

### `test` / `[`

evaluates conditional expressions according to POSIX.1-2024:

```bash
# file checks
[ -f "$file" ]      # regular file exists
[ -d "$dir" ]       # directory exists
[ -e "$path" ]      # path exists
[ -s "$file" ]      # file exists and is not empty
[ -L "$link" ]      # symbolic link exists
[ -r "$file" ]      # readable
[ -w "$file" ]      # writable
[ -x "$file" ]      # executable

# string checks
[ -z "$str" ]       # string is empty (length 0)
[ -n "$str" ]       # string is non-empty
[ "$a" = "$b" ]     # string equality
[ "$a" != "$b" ]    # string inequality

# integer checks
[ "$x" -eq "$y" ]   # equal
[ "$x" -ne "$y" ]   # not equal
[ "$x" -lt "$y" ]   # less than
[ "$x" -le "$y" ]   # less than or equal
[ "$x" -gt "$y" ]   # greater than
[ "$x" -ge "$y" ]   # greater than or equal

# boolean combinations
[ ! -f "$file" ]
[ -f "$file" -a -r "$file" ]
[ -d "$dir" -o -d "$alt_dir" ]
```

### `eval`

parses and executes dynamic shell code within the current session:

```bash
sh {
    cmd="export TARGET=prod"
    eval "$cmd"
}
```

### `export` & `readonly`

- `export VAR=val`: marks variables for export to subprocesses.
- `readonly VAR`: marks variables as immutable.

### `set` & `shift`

- `set -- a b c`: sets positional parameters (`$1`, `$2`, `$3`, `$#`).
- `shift [N]`: shifts positional parameters left by `N`.
- `set -e` / `set -u` / `set -x` / `set -o pipefail`: configures shell execution options.

`set -u` is the POSIX engine's own state: a POSIX script starts with it off and turns it on with `set -u`, whatever native's `nounset` setting (on by default) says. a subshell inherits it. `set -e` is ignored for any command being tested — every element of an `&&`/`||` list except the last, every `!`-negated pipeline, and everything evaluated inside `if`/`while`/`until` conditions.

### special built-in errors

an error in a special built-in's utility ends a non-interactive shell with the built-in's status (POSIX 2.8.1): a misused option or operand of `break`, `continue`, `.`, `eval`, `exit`, `export`, `readonly`, `return`, `set`, `shift`, `trap` and `unset`, a syntax error in the text `eval` or `.` reads, `unset` of a readonly variable, and a failed redirection. `EXIT` traps still run. a subshell, a pipeline stage and a command substitution are shells of their own, so the error ends them and not the shell around them. `command` drops the special properties, so `command shift x` only fails. a shift count past `$#` is the one error that does not end the shell, since bash does not exit for it either. an interactive shell keeps running. errors of regular built-ins such as `cd` and `umask` only set the status.

### `read`

reads a line from standard input, performing `$IFS` splitting into variables:

```bash
sh {
    echo "alice 100" | {
        read -r name score
        echo "user $name has score $score"
    }
}
```

### `trap`

runs an action when the shell receives a signal, or on `EXIT` when it leaves:

```bash
sh {
    trap 'echo "cleaning up..."; rm -f /tmp/lock' EXIT INT TERM
}
```

the action runs once the command the signal arrived during has finished, keeps
`$?` as it was, and leaves the shell when it runs `exit`. `trap '' SIG` ignores
the signal, in the shell and the commands it starts; `trap - SIG` restores the
default, so an untrapped `USR1` ends the shell as it would any process. both
engines share one table: a native `trap` takes fsh code and a POSIX `trap`
shell code, and `EXIT` runs once, when the shell process leaves, never after a
single line at the prompt. a subshell keeps what its parent ignores and none of
its other traps. `KILL` and `STOP` cannot be trapped.

### `.` / `source`

reads and executes commands from a file in the caller's environment context.

### `type`, `command`, `exec`, `alias`

- `type <name>`: displays resolution type (builtin, function, alias, file path).
  in auto mode it also reports an fsh command the router would run natively
  (`type git` says builtin); `--posix` and a `sh { … }` block report only what
  the POSIX frontend itself can run.
- `command <name> [args]`: bypasses shell functions and aliases.
- `exec <cmd>`: replaces the shell process.
- `alias <name>=<val>` / `unalias <name>`: defines/removes command aliases. the POSIX engine substitutes an alias the way POSIX 2.3.1 describes: the shell reads one complete command at a time and substitutes at command words as it reads, so a definition applies to the commands after the one that holds it (a use on the same line, or inside the same compound command, is not substituted) and a function body is substituted when the function is defined. a value ending in a blank makes the next word eligible too, and an alias is not substituted again inside its own value. a quoted word, a word after `for`, in a `case` pattern, in a here-document body or in a redirection target is never an alias. one table (`Env::aliases`) serves both engines, so an alias defined by either takes effect in the other, written in the syntax of the engine that runs it. an alias whose value only parses together with the rest of its line (`alias w='while true; do'`) is rejected, because the script is checked as written before it runs.

---

## subshell isolation & control structures

### subshell blocks `( ... )`

commands executed inside parentheses run in an isolated environment scope:

```bash
sh {
    VAR="original"
    (
        VAR="modified"
        cd /tmp
        echo "inside: $VAR, in $(pwd)"
    )
    echo "outside: $VAR, in $(pwd)" # outside: original, in original directory
}
```

modifications to variables and directory changes inside `( ... )` are discarded when the subshell terminates.

### control flow

all standard POSIX control structures execute natively:
- `if ... then ... elif ... else ... fi`
- `for var in list; do ... done`
- `while condition; do ... done`
- `until condition; do ... done`
- `case word in pattern) ... ;; esac`
- `break [N]` and `continue [N]`

---

## compatibility matrix

| feature | posix standard | bash 5+ | fshell support |
|---|---|---|---|
| parameter expansions (`${var:-def}`, etc.) | yes | yes | full in-process |
| `$IFS` field splitting | yes | yes | full in-process |
| pathname expansion (globbing) | yes | yes | full in-process |
| C-style arithmetic (`$((...))`) | yes | yes | full in-process |
| `test` / `[` conditional syntax | yes | yes | full in-process |
| extended test `[[ ... ]]` | no | yes | in-process; `-eq -ne -lt -le -gt -ge` evaluate both operands as arithmetic expressions, as bash does, where `[ ]` and `test` accept only integers |
| subshell scoping `( ... )` | yes | yes | transactional scope clone |
| dynamic `eval` | yes | yes | full in-process |
| signal traps (`trap`) | yes | yes | shared with the native engine; actions run between commands |
| virtualenv activation (`source activate`) | n/a | yes | verified full compatibility |
| process substitution `<(cmd)` | no | yes | not supported |
| arrays (`arr=(a b c)`) | no | yes | indexed arrays in-process: assignment, `arr+=(…)`, `${arr[i]}`, `${#arr[@]}`, `${arr[@]:start:length}` and iteration over `"${arr[@]}"`; associative arrays (`declare -A`) are not supported |
| `umask` | yes | yes | query and set |
| `alias` / `unalias` | yes | yes | in-process (registered on the fsh alias table) |
| `ulimit` | yes | yes | query/set (`-f`, `-n`, `-c`, `-s`, `-v`) |


---

## known limits

these are explicit gaps, not silent fallbacks:

- `select` is not accepted by the shell parser; use a `while read` loop.
- `trap ERR` is not implemented and is refused as an unknown condition. `trap ... EXIT` and signal traps are.
- a trapped signal does not interrupt `wait`: its action runs once `wait` returns.
- `shopt` implements `nullglob`, `nocaseglob` and `globstar`. `dotglob`, `extglob`, `failglob` and `lastpipe` are reported as unsupported rather than accepted as no-ops.
- `kill -l` prints signal names; bash's numbered table format is not reproduced.
- `$-` reports `hB` plus enabled flags but does not include bash's `c` command-string marker.
