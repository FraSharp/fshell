# migrating to fshell from bash, zsh, and fish

this guide is a practical side-by-side migration reference for converting muscle memory, shell scripts, and startup configurations from Bash, Zsh, and Fish to fshell (`fsh`).

---

## table of contents

- [core philosophy & mental model](#core-philosophy--mental-model)
- [syntax translation cheat sheet](#syntax-translation-cheat-sheet)
- [variables & data types](#variables--data-types)
- [pipelines & data processing](#pipelines--data-processing)
  - [filtering](#filtering)
  - [column projection](#column-projection)
  - [sorting & limiting](#sorting--limiting)
  - [aggregation & counting](#aggregation--counting)
  - [records at the external boundary](#records-at-the-external-boundary)
- [functions & parameters](#functions--parameters)
- [control flow & loops](#control-flow--loops)
- [string manipulation & parameter modifiers](#string-manipulation--parameter-modifiers)
- [shell options (`set` vs `setopt`)](#shell-options-set-vs-setopt)
- [startup files & configuration](#startup-files--configuration)
- [errors and diagnostics](#errors-and-diagnostics)
- [zero-rewrite migration with posix blocks](#zero-rewrite-migration-with-posix-blocks)

---

## core philosophy & mental model

traditional shells treat all command I/O as flat, untyped byte streams. getting structured information out of `ps`, `ls`, or `git` requires piping output through text-chopping utilities (`awk`, `sed`, `cut`, `grep`, `xargs`).

in fshell:
- **commands yield structured records**: `ps` and `ls` return streams of typed `Val::Map` objects (`pid: Int`, `size: Int`, `modified: DateTime`).
- **pipeline stages are language keywords**: `filter`, `map`, `sort`, `count`, and `limit` execute in-process without spawning external subprocesses.
- **polyglot posix engine**: you do not need to rewrite existing Bash scripts or virtualenv hooks — run them unchanged via `sh { ... }`, `source --bash`, `--posix`, or a POSIX shebang. routing is decided for the whole input: a script or `-c` runs on the POSIX engine when all of it is shell syntax and nothing in it is native-only. one native-only construct (`let`, `fn`, `match`, `sh { ... }`, or a command only fsh provides) makes the entire input native, so `let x = 1; for i in 1 2; do echo $i; done` is a parse error rather than a native line followed by a POSIX loop; wrap the shell part in `sh { ... }` to mix the two: `let x = 1; sh { for i in 1 2; do echo "$i"; done }`. a line typed at the prompt runs natively first, keeping fsh's in-process commands and typed values.

---

## syntax translation cheat sheet

| task | bash / zsh | fish | fshell (`fsh`) |
|---|---|---|---|
| declare variable | `x=42` | `set x 42` | `let x = 42` |
| declare local variable | `local x=42` | `set -l x 42` | `local x = 42` |
| export environment | `export VAR="val"` | `set -x VAR "val"` | `export VAR="val"` |
| define function | `deploy() { ... }` | `function deploy; ...; end` | `fn deploy(env, target) { ... }` |
| if statement | `if [ -f "$f" ]; then ...; fi` | `if test -f $f; ...; end` | `if condition { ... }` or `sh { if [ -f "$f" ]; then ...; fi }` |
| for loop | `for i in 1 2 3; do ...; done` | `for i in 1 2 3; ...; end` | `for i in [1, 2, 3] { ... }` |
| while loop | `while [ $i -lt 5 ]; do ...; done`| `while test $i -lt 5; ...; end` | `while i < 5 { ... }` |
| math / arithmetic | `$(( x * 2 + 1 ))` | `math "$x * 2 + 1"` | `(x * 2 + 1)` or `$(( x * 2 + 1 ))` |
| capture output | `out=$(cmd)` or `out=`cmd`` | `set out (cmd)` | `let out = $| cmd |` or `let out = $(cmd)` |
| string interpolation | `"hello, $USER"` | `"hello, $USER"` | `"hello, {user}"` |
| process substitution | `diff <(cmd1) <(cmd2)` | `diff (cmd1 | psub) (cmd2 | psub)` | `diff <(cmd1) <(cmd2)` |
| sequential commands | `cmd1; cmd2` | `cmd1; cmd2` | `cmd1; cmd2` |
| boolean AND chaining | `cmd1 && cmd2` | `cmd1; and cmd2` | `cmd1 && cmd2` |
| boolean OR chaining | `cmd1 \|\| cmd2` | `cmd1; or cmd2` | `cmd1 \|\| cmd2` |

---

## variables & data types

### scalars & rich types

in bash/zsh, variables are fundamentally strings. in fshell, variables have native types:

```fsh
# numbers
let count = 42
let ratio = 0.75

# booleans
let is_active = true

# lists
let servers = ["srv-1", "srv-2", "srv-3"]

# maps
let config = {
    host: "127.0.0.1",
    port: 8080,
    tls: true,
}

# access map fields with dot notation:
let p = config.port
```

### environment variables

```fsh
# set environment variable for subprocesses
export RUST_LOG="debug"

# inline environment variable for a single command
PORT=3000 node server.js
```

---

## pipelines & data processing

### filtering

filtering processes with high CPU usage:

```bash
# bash: parse text with awk
ps aux | awk '{if ($3 > 50.0) print $2, $11}'

# fish:
ps aux | awk '{if ($3 > 50.0) print $2, $11}'

# fsh: filter typed numeric property
ps | filter cpu > 50.0 | map pid command
```

filtering files larger than 10MB:

```bash
# bash
find . -maxdepth 1 -type f -size +10M

# fsh
ls | filter type == "file" and size > 10M | map name size
```

### column projection

extracting specific columns:

```bash
# bash / zsh: column numbers via awk/cut
cat /etc/passwd | cut -d: -f1,7

# fsh: project field names directly
ps | map pid command user
```

### sorting & limiting

```bash
# bash: sort by column 5 numerically in descending order, then take top 10
ls -la | sort -k5 -n -r | head -n 10

# fsh: sort by typed field name, slice with limit
ls | sort size desc | limit 10 | @table
```

### aggregation & counting

```bash
# bash: count lines
grep -c "ERROR" server.log
ls | wc -l

# fsh: count records in stream
cat server.log | grep "ERROR" | count
ls | filter size == 0 | count
```

### records at the external boundary

a pipeline hands an external command one record per line. an empty string value is one empty record, so it arrives as a blank line:

```fsh
let s = ""
$s | /usr/bin/wc -c    # 1
```

a command that writes bytes keeps its byte count: `printf '' | wc -c` is 0. the difference is between a value (a record) and a byte stream.

---

## functions & parameters

### function definitions

bash / zsh:
```bash
deploy_service() {
    local service="$1"
    local port="$2"
    echo "deploying $service to port $port"
}
```

fshell:
```fsh
# typed parameters with structural validation
fn deploy_service(service: String, port: Int) {
    echo "deploying {service} to port {port}"
}

# bare parameter syntax (shell ergonomic style)
fn deploy service port {
    echo "deploying {service} to port {port}"
}
```

---

## control flow & loops

### `for` loops

bash / zsh:
```bash
for file in *.log; do
    echo "compressing $file"
    gzip "$file"
done
```

fshell:
```fsh
let logs = $| ff --depth 1 --paths name = "*.log" |
for file in $logs {
    echo "compressing {file}"
    gzip "{file}"
}

# iterating over explicit lists:
for server in ["prod-1", "prod-2"] {
    echo "deploying to {server}"
}

# numeric range iteration:
for i in {1..5} {
    echo "attempt {i}"
}
```

### `while` loops

bash / zsh:
```bash
count=0
while [ $count -lt 5 ]; do
    echo "count: $count"
    count=$((count + 1))
done
```

fshell:
```fsh
let count = 0
while count < 5 {
    echo "count: {count}"
    count += 1
}
```

### pattern matching (`match`)

instead of complex `case ... esac` blocks:

```fsh
match status {
    200 => echo "OK",
    404 => echo "Not Found",
    500 => echo "Internal Error",
    _   => echo "Other status: {status}",
}
```

---

## string manipulation & parameter modifiers

fshell supports the standard parameter expansion modifiers from bash/zsh:

| operation | bash / zsh | fshell (`fsh`) |
|---|---|---|
| default value if unset | `${VAR:-"default"}` | `${VAR:-"default"}` |
| assign default if unset | `${VAR:="default"}` | `${VAR:="default"}` |
| error if unset | `${VAR:?"required"}` | `${VAR:?"required"}` |
| substring (offset:len) | `${VAR:0:5}` | `${VAR:0:5}` |
| string length | `${#VAR}` | `${#VAR}` or `string length $VAR` |
| remove shortest prefix | `${VAR#prefix}` | `${VAR#prefix}` |
| remove longest prefix | `${VAR##*/}` | `${VAR##*/}` or `${VAR:t}` (tail) |
| remove shortest suffix | `${VAR%suffix}` | `${VAR%suffix}` |
| remove longest suffix | `${VAR%%.*}` | `${VAR%%.*}` or `${VAR:r}` (root) |
| replace first | `${VAR/pattern/repl}` | `${VAR/pattern/repl}` |
| replace all | `${VAR//pattern/repl}`| `${VAR//pattern/repl}` |
| uppercase | `${VAR^^}` (bash) / `${(U)VAR}` (zsh) | `${VAR:u}` or `string upper $VAR` |
| lowercase | `${VAR,,}` (bash) / `${(L)VAR}` (zsh) | `${VAR:l}` or `string lower $VAR` |

---

## shell options (`set` vs `setopt`)

| bash / zsh flag | bash command | zsh command | fshell (`fsh`) command |
|---|---|---|---|
| exit on error | `set -e` | `setopt errexit` | `setopt errexit` |
| error on unset variable | `set -u` | `setopt nounset` | `setopt nounset` |
| pipeline fail on any error | `set -o pipefail` | `setopt pipefail` | `setopt pipefail` |
| print commands before exec | `set -x` | `setopt xtrace` | `setopt xtrace` |
| case-insensitive globbing | `shopt -s nocaseglob` | `unsetopt caseglob`| `setopt nocaseglob` |
| empty glob expansion | `shopt -s nullglob` | `setopt nullglob` | `setopt nullglob` |
| prevent overwrite redirection | `set -C` / `set -o noclobber` | `setopt noclobber` | `setopt noclobber` |
| auto-cd into directories | `shopt -s autocd` | `setopt autocd` | `setopt autocd` (on by default) |

---

## startup files & configuration

| purpose | bash | zsh | fish | fshell (`fsh`) |
|---|---|---|---|---|
| interactive startup | `~/.bashrc` | `~/.zshrc` | `~/.config/fish/config.fish` | `~/.config/fsh/init.fsh` |
| persistent shell options | inside rc script | inside rc script | universal variables | `setopt --save`, kept in `~/.config/fsh/settings.toml` |
| prompt customization | `$PS1` in `.bashrc` | `$PROMPT` in `.zshrc` | `fish_prompt` function | `~/.config/fsh/prompt.toml`, or a template in `config set prompt "…"` / `FSH_PROMPT` |
| command aliases | `alias ll='ls -l'` | `alias ll='ls -l'` | `alias ll='ls -l'` | `alias ll="ls -l"` in `init.fsh`, or `alias --save` |
| directory jump database | autojump / z / zoxide | z / zoxide | zoxide | built-in `z` / `zi` (`frecency.db`) |
| command history | `~/.bash_history` | `~/.zsh_history` | `~/.local/share/fish/fish_history` | SQLite `~/.config/fsh/history.db` |

a login fsh sources `/etc/profile`, the first of `~/.bash_profile`, `~/.bash_login` and `~/.profile`, then `~/.zprofile`, so the `PATH` your old shell's login files set carries over. an interactive fsh does not source `~/.bashrc` or `~/.zshrc`, which are written for that shell; move what you need into `init.fsh`, or name a file to source with `config set --save host_rc "~/.bashrc"`. see [startup files](CONFIGURATION.md#startup-files).

---

## errors and diagnostics

every failure is a diagnostic with a stable code (`FSH-*-###`), a severity, a class and a source location. `explain` describes the last one, and `explain FSH-TYPE-001` describes a code.

```fsh
try {
    let port: Int = "8080"
} catch |err| {
    echo "failed [{err.code}]: {err.message}"
} finally {
    echo "done"
}
```

- **`try` catches engine failures** (a type error, an unknown name, a denied capability); a command that fails, such as `cat` on a missing file, is a command failure and leaves `$?` set instead. `try --status` also catches command failures with no report, and gives the catch binding the command's status.
- **`finally` runs on every way out**, including `return`, `exit`, `errexit` and Ctrl+C. Without an interrupt, a transfer inside it wins and its own failure becomes the original failure's cause; during an interrupt, cleanup runs but 130 stands.
- **`$last_error` and `$err` are the same read-only record** the catch binding receives. They hold the last foreground error, never a warning, and the shell sets them.

the catch binding, `$last_error` and a JSON diagnostic are the same record; it carries every key and a `rendered` field with the text the shell would have printed. `docs_url` is now always a link to that code's section in the generated error index, not `null`.

`explain CODE` prints the code's metadata, description, related codes, documentation link and, when the session last failed with that code, the occurrence. `explain --list` is one record per live code with `code`, `name`, `category`, `severity`, `class`, `status`, `description`, `aliases`, `related` and `docs_url`; retired codes explain why they left. `fsh --explain CODE` answers without starting a shell, so an editor or a CI job can use it.

the table keeps only codes a user can see. `FSH-PARSE-006` (an unterminated quote is incomplete input the editor continues), `FSH-EXEC-004` (a false condition is an outcome with status 1, not a report), `FSH-MATH-003`, `FSH-LNT-003`, `FSH-SBX-001` and `FSH-ARC-001` to `FSH-ARC-003` are retired; `explain` names each one and its replacement. `FSH-PARSE-001` is `DataParseError` now: a builtin could not parse its input, which is a command failure rather than a grammar error. `FSH-RT-004` is the generic engine fault, so `FSH-GEN-001` is the generic command failure; arithmetic overflow is `FSH-MATH-002`. A `break`, `continue` or `return` with no loop or function to end is `FSH-RT-005` wherever it surfaces, at the top level, in a function body or on a REPL line. The interactive hint after a bare `name=value` assignment declares a variable is the note `FSH-LNT-005`, which `error_policy` can allow, and a `settings.toml` entry startup skips is `FSH-CFG-001` instead of a plain `fsh: PATH:` line. A POSIX syntax error names where it is, as bash does: `script.sh: line 3: syntax error`, `fsh: -c: line 1: syntax error` for a command line, and `syntax error: unexpected end of file` when the input stops inside a construct that has no keyword closer; a compound command that stops before it closes instead names the keyword the input is missing (``unexpected end of input, the `for` loop is not closed; expected `done` ``), labelled at the keyword that opened it. A stray `break`, `continue` or `return` is labelled at the keyword itself.

error output follows the destination. `--error-format` (or `error_format`) chooses `auto`, `human`, `compact`, `explain`, `json` or `posix`; `graphical` is still accepted and means `human`. With `auto`, a terminal gets the framed human report and a pipe or file gets one compact line per diagnostic:

```console
$ fsh --native -c 'let r = 1 / 0'
<command-line>:1:9: error[FSH-MATH-001]: division by zero
```

the human report reads like a compiler's: it opens with the same `error[CODE]: message` line as the compact form, then the source lines its labels point at. a label covers only the text it names (`1 / 0`, not the whitespace before it), a command's failure points at that command, and an error inside a function also points at each call that led to it. help appears only when it says something the message does not; a concrete fix is drawn as the changed line, such as the closing quote an unterminated string needs or the field a misspelt one meant. messages are lowercase and quote code in backticks: ``variable `port` is not defined``, ``cannot add `String` to `List` ``, `nosuchcmd: command not found`. a file error states the operating system's reason without its number, as `cat: notes.txt: No such file or directory` does, and is `FSH-IO-001` wherever it comes from. a member access on a value without that field is `FSH-RT-006`. in a POSIX script, the messages are bash's — `nope: unbound variable`, `x: parameter not set`, `test: a: integer expression expected`, and ``unexpected end of file while looking for matching `"' `` for an unterminated quote — except that an unfinished compound command names the keyword that would close it.

in the library, `fshell_core::diagnostic::ErrorCode` is still the name the code type is re-exported under, for one release; new code uses `Code`.

`json` is now NDJSON: one object per diagnostic per line, with `schema_version` and a deterministic `rendered` report, so a build log with several failures is one object per line. `posix` writes POSIX shell text with no code or frame, and a run through the POSIX engine uses it unless a format was chosen. `error_color` is `auto`, `always` or `never` (`true` and `false` are still read); `NO_COLOR` and `TERM=dumb` are honoured.

---

## zero-rewrite migration with posix blocks

you do not need to rewrite legacy shell scripts or tools when switching to fshell.

### 1. inline posix blocks

embed existing complex bash/sh code directly into `.fsh` scripts:

```fsh
let build_env = "production"

# runs directly via fshell-posix in the same process
sh {
    if [ "$build_env" = "production" ]; then
        export CFLAGS="-O3"
        make release
    fi
}
```

### 2. sourcing python virtualenvs

Python `venv` activation scripts execute seamlessly:

```fsh
source --bash .venv/bin/activate
```

the updated `$PATH`, `$VIRTUAL_ENV`, and prompt indicators apply directly to your interactive session.

### 3. third-party tool integrations

initialize standard developer tools using built-in helpers in `~/.config/fsh/init.fsh`:

```fsh
# direnv environment switcher
direnv_init

# fzf fuzzy finder
fzf_init
```

zoxide needs no setup: `z` and `zi` are built in and keep their own frecency database. the prompt is fsh's own (`prompt`, `config`), so a starship configuration does not carry over.
