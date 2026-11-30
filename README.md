# fshell (fsh)

a unix shell that passes structured data through pipes instead of text.

fshell keeps the syntax you already know (pipes, redirections, `&&`, globs, job control), but the values passed between commands have types: a number stays a number, a date stays a date, and a file listing is a list of records with named fields. you filter and sort by field name instead of splitting columns with `awk`, and `@json`, `@csv` and `@table` convert records to text and back.

existing bash and zsh scripts run through a bundled POSIX engine, so you don't need to rewrite them to switch.

**status:** work in progress. i use it every day, but bash and zsh have been tested for decades longer; the known gaps are listed in [what's rough today](#whats-rough-today).

---

## examples

list the docs over 20KB, sorted by the biggest first:

```console
$ ls docs | filter size > 20KB | sort size desc | map name size | @table
| name                 | size  |
|----------------------|-------|
| LANGUAGE.md          | 42024 |
| BUILTINS.md          | 36543 |
| PERFORMANCE-AUDIT.md | 31087 |
| ARCHITECTURE.md      | 30113 |
| PIPELINES.md         | 21430 |
```

show the last three commits with their short hash, author and subject:

```console
$ git log 3 | map short author subject | @table
| short   | author   | subject                                                 |
|---------|----------|---------------------------------------------------------|
| 40a3cf9 | FraSharp | docs: rewrite the readme around what fshell does today  |
| 05aa978 | FraSharp | tests: give the bare count test an empty standard input |
| a9ad276 | FraSharp | parser: report a missing closer at the end of input wh… |
```

a few more:

```fsh
cat requests.ndjson | @json | filter status >= 500 | map path ms   # list the failed requests in a JSON log
git status | filter worktree == "modified" | map path                # list the files modified in the worktree
du -d 1 | sort size desc | limit 5                                   # show the five biggest directories here
df | filter use_percent > 90                                         # list the filesystems over 90% full
ps | filter cpu > 20.0 | sort cpu desc | @table                      # list the processes using more than 20% CPU
```

---

## features

### built-in commands that emit records

the common commands are built in. when their output goes into a pipeline they send records instead of formatted text; at a terminal the shell draws those records — a listing's grid or long form, or the record table — from the same values.

| command | what it emits |
|---|---|
| `ls` | `name`, `type`, `size`, `last_modified`, `git_status`, … |
| `ps` | `pid`, `ppid`, `user`, `cpu`, `rss`, `state`, `command`, … |
| `git status` / `log` / `branch` / `head` | changes, commits and branches, read from the repository without starting `git` |
| `du` / `df` | disk usage per directory; size, free space and inodes per filesystem |
| `files` | every file under a directory, like `find` |
| `history` | every command you ran, with its exit code, duration and directory |
| `doctor` | one record per check of your setup |

any other `git` subcommand or flag (`git commit`, `git push`, `git status --porcelain`) runs the real `git`.

### fields checked before running

commands declare the fields they emit, so <kbd>Tab</kbd> completes field names: `ls | filter <Tab>` offers `name`, `size`, `type` and the rest, `git status | filter <Tab>` offers the status fields, and `ls | map name size | sort <Tab>` offers only `name` and `size`.

the same fields are checked before a pipeline runs, so a misspelt field is an error instead of an empty or unsorted result:

```console
$ ls | sort sise
error[FSH-PIPE-004]: no record reaching this stage has a field `sise`
  ╭▸ <command-line>:1:11
  │
1 │ ls | sort sise
  │           ━━━━
  │
  ╰ note: the records carry `directory`, `inode`, `name`, `depth`, `type`, `size`, `last_modified`, `permissions`, `git_status`, `is_executable`, `is_symlink`
help: did you mean `size`?
  ╭╴
1 - ls | sort sise
1 + ls | sort size
  ╰╴
```

an unquoted word in a `filter` names a field too: `ls | filter type == dir` is rejected, and the text is written `"dir"`.

### the last result

at the prompt, `_` holds the records the last command printed, so you can filter them again without running the command again:

```fsh
du -s * | sort size desc
$_ | limit 5 | map path size
```

### `undo`

before a redirection writes to a file, the shell keeps what the file held. `undo` puts back the files the last command line wrote that way, and running it again reaches the line before:

```fsh
sort names.txt > names.txt            # `>` empties the file before sort reads it
undo                                  # restored names.txt
```

it covers lines typed at the prompt and `fsh -c` commands, in both engines, but not scripts or files a program writes by itself. if anything has changed one of those files since, `undo` touches none of them.

### json and csv

`@json` and `@csv` parse text into records and write records back out as text. a JSON array, or a stream of one JSON object per line, becomes one record per item:

```fsh
cat users.json | @json | filter active == true | map name email | @csv > active.csv
ps | filter cpu > 20.0 | @json        # one JSON object per line
echo $payload | json '.items[].id'    # select values with a jq-like path
```

`@table`, `@bar`, `@yaml` and `@msgpack` format records for output.

### posix scripts

```bash
fsh --posix setup.sh                  # run a sh/bash script unchanged
```

```fsh
sh {                                  # run POSIX code inside a .fsh script
    for f in *.log; do gzip "$f"; done
}
source --bash .venv/bin/activate      # source a bash script, e.g. a python virtualenv
```

`set -e`, `set -u`, `trap`, `local`, `readonly` and the other common builtins work in the POSIX engine. the [compatibility notes](docs/POSIX-COMPATIBILITY.md) list what still differs.

### the .fsh language

anything you type at the prompt works in a `.fsh` script, and the other way round. the syntax is close to rust: types are inferred, and you can declare them where you want them checked.

```fsh
fn deploy(service: String, port: Int) {
    echo "deploying {service} on port {port}"
}

let stage = "prod"

match $stage {
    "prod" => { deploy "api" 443 }
    _      => { deploy "api" 8080 }
}
```

errors are values you can catch and inspect, `on exit` runs a block when the script ends, and `every` repeats a block at an interval:

```fsh
try {
    let port: Int = "8080"
} catch |err| {
    echo "bad config: {err.message}"
}

on exit { rm -f /tmp/deploy.lock }

every 5s { ps | sort cpu desc | limit 10 | @table }
```

### interactive shell

- **completion menu:** <kbd>Tab</kbd> opens a fuzzy, multi-column menu for files, commands, flags, variables, jobs and fields.
- **suggestions:** grey text from your history and the filesystem while you type; <kbd>Right</kbd> accepts it.
- **welcome banner:** a locale-aware wordmark at start-up, with an ASCII fallback; `unsetopt --save welcome` keeps it off.
- **history:** <kbd>Ctrl+R</kbd> searches inline and <kbd>Alt+H</kbd> opens a full-screen explorer. `history` is also a command, so `history --exit 1 --limit 10` lists your last ten failed commands as records.
- **alias expansion:** an alias expands when you type the space after it, so you see the real command before running it. one <kbd>Backspace</kbd> turns it back into the alias.
- **git prompt:** branch, changes and ahead/behind, read from the repository without running `git status`.
- **themes:** 24-bit colour, several built-in palettes, and a full-screen editor for options, themes and aliases (`config edit`).
- **reload:** `reload --full` restarts the shell binary and keeps your variables, functions, capabilities, hooks, options and current directory.
- **configuration:** all of the above is built into the binary, so there are no plugins to install. your own setup goes in `~/.config/fsh/init.fsh`, and what you save with `--save` in `settings.toml`.

commands like `rm -rf /` ask for confirmation at the prompt and are refused in scripts.

the keybindings and widgets are documented in [docs/WIDGETS.md](docs/WIDGETS.md).

---

## goodies

### did you mean

a mistyped command is reported like any other failure, and the correction is named wherever the report is written — a script, `fsh -c` or the prompt. in the interactive shell it can also be edited straight away:

```console
$ gti status
error[FSH-EXEC-001]: gti: command not found
  ╭▸ <repl:1>:1:1
  │
1 │ gti status
  │ ━━━━━━━━━━
  │
  ╰ help: did you mean `git`?
press `e` to edit `git status`
```

### errors you can read

errors point at the exact spot in your code and suggest a fix:

```console
$ fsh build.fsh
error[FSH-PARSE-005]: expected an expression, found `,`
  ╭▸ build.fsh:1:15
  │
1 │ let x = [1, 2,, 3]
  │               ━
  │
  ╰ help: remove the extra `,`
```

an unfinished construct points at where it was opened and shows the text that closes it:

```console
$ fsh -c 'let greeting = "hello'
error[FSH-PARSE-003]: unterminated string
  ╭▸ <command-line>:1:16
  │
1 │ let greeting = "hello
  │                ━ this `"` is never closed
  ╰╴
help: add `"` to close it
  ╭╴
1 │ let greeting = "hello"
  ╰╴                     +
```

every error has a code: `explain FSH-PARSE-005` describes it in more detail, and `explain --list` lists them all. `fsh --explain FSH-PARSE-005` answers without starting a shell, and `fsh --error-format json` prints errors as JSON, for editors and CI.

### `mark` and `grep`

`grep` keeps only the lines that match. `mark` keeps every line and highlights the ones that match, so you can see a warning together with what happened before and after it:

```console
$ cat build.log | mark warning
compiling fshell-core
compiling fshell-engine
> warning: unused variable `x`
compiling fshell-repl
finished in 41s

$ cat build.log | grep warning
warning: unused variable `x`
```

use `grep` to narrow the output down, and `mark` to read it in context.

### bar charts

`@bar` draws a bar chart from any numeric field:

```console
$ du -d 1 crates | filter path != "crates" | sort size desc | limit 4 | map path size | @bar
crates/fshell-repl      █████████████████████████████████████████████     1.5 MB
crates/fshell-builtins  ████████████████████████████████████     1.2 MB
crates/fshell-engine    ███████████████████████████████████     1.1 MB
crates/fshell-core      ████████████████████████████   942.1 KB
```

### `z` and `zi`

`z fshell` jumps to the directory you visit most often whose path contains "fshell". `zi` opens a picker with all of them. both are built in, so you don't need zoxide.

### history

every command is saved with its exit code, duration and directory, including the ones run by scripts and `fsh -c`. besides searching it, you can query it:

```fsh
history --stats                       # totals, success rate, most used commands
history --cwd                         # commands run in this directory
history --exit 1 --limit 10           # the last ten failed commands
```

### `du`

`du` reads sibling directories in parallel and counts hard-linked files only once. it reports sizes in 1K blocks on macOS too, the same as GNU `du`, and in a pipeline it emits one record per directory with its size, file count and directory count.

---

## installation

### requirements

- Linux or macOS
- Rust 1.100 or newer ([rustup.rs](https://rustup.rs))
- a C compiler (on macOS, the Xcode command line tools)

### build from source

```bash
git clone https://github.com/FraSharp/fshell
cd fshell
cargo install --path .                  # installs fsh into ~/.cargo/bin
```

there are no prebuilt binaries yet.

### make it your login shell

```bash
command -v fsh                 # the full path to fsh
cat /etc/shells                # it has to be listed here; add it (as root) if it isn't
chsh -s "$(command -v fsh)"
```

log out and back in to try it. to go back, `chsh -s /bin/zsh` (or any shell you know is installed).

---

## quick start

```bash
fsh                                       # interactive shell
fsh -c 'ps | filter cpu > 20.0 | @table'  # run one pipeline and exit
fsh deploy.fsh                            # run a .fsh script
fsh --posix setup.sh                      # run an existing sh/bash script
```

`help` lists every command and topic, and `help filter` explains one.

---

## pipeline reference

these stages are part of the language and run inside the shell, without starting a process:

| stage | what it does | example |
|---|---|---|
| `filter <expr>` | keep items where the condition holds | `ls \| filter size > 1MB` |
| `map <fields...>` | keep only these fields (`a.b` reaches inside), or compute new ones in parentheses | `ps \| map pid (cpu / 100.0)` |
| `sort [field] [asc\|desc]` | sort by a field | `ls \| sort size desc` |
| `limit <n>` | keep the first n items | `ps \| sort cpu desc \| limit 5` |
| `count` | count the items | `ls \| filter size == 0 \| count` |
| `mark <pattern>` | highlight matching lines, keep the rest | `cat build.log \| mark "WARN"` |

`grep` also works on records. size literals use SI and binary units: `10KB` is 10,000 bytes, `10KiB` is 10,240.

the full reference is in [docs/PIPELINES.md](docs/PIPELINES.md).

---

## documentation

- [language reference](docs/LANGUAGE.md): syntax, types, control flow, errors
- [pipelines](docs/PIPELINES.md): stages, `@` operators, exit codes and `pipefail`
- [built-ins](docs/BUILTINS.md): every command, and the fields it emits
- [posix compatibility](docs/POSIX-COMPATIBILITY.md): what the POSIX engine covers
- [configuration](docs/CONFIGURATION.md): startup files, `settings.toml`, `prompt.toml`, hooks
- [line editor & widgets](docs/WIDGETS.md): keys, history explorer, status bar
- [migration guide](docs/MIGRATION.md): bash, zsh and fish side by side
- [architecture](docs/ARCHITECTURE.md): how it's built
- [security](docs/SECURITY.md): the guard against destructive commands

---

## what's rough today

fshell is a work in progress. these are the known gaps:

- **the POSIX engine isn't bash.** most scripts run, but some corners still behave differently. for example, `trap … ERR` is refused, because only `EXIT` and signals are trap conditions.
- **`json` paths are a small part of jq.** fields, indexes (negative ones count from the end) and `[]` work; filters, pipes and slices don't.

if one of these matters to you, open an issue. contributions are welcome.

---

## contributing

see [CONTRIBUTING.md](CONTRIBUTING.md) for setup, tests, CI and pull requests.

```bash
cargo build --release
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

---

## license

[GPLv3](LICENSE)
