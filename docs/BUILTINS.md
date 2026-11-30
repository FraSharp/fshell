# fshell built-in commands reference

this document is the definitive reference for all built-in commands in fshell (`fsh`).

---

## table of contents

- [built-in architecture & handler type](#built-in-architecture--handler-type)
- [navigation & directory stack](#navigation--directory-stack)
- [environment & configuration](#environment--configuration)
- [filesystem & file inspection](#filesystem--file-inspection)
- [process management & job control](#process-management--job-control)
- [data streams & transformation](#data-streams--transformation)
- [shell introspection & assistance](#shell-introspection--assistance)
- [integrations](#integrations)
- [additional builtins](#additional-builtins)
- [capabilities, sandbox & text replacement](#capabilities-sandbox--text-replacement)
  - [sandbox & capabilities](#sandbox--capabilities)
  - [replace](#replace)
- [posix standard builtins](#posix-standard-builtins)

---

## built-in architecture & handler type

a command is implemented as a builtin if:
1. it emits structured `Val` objects (`Val::Map`, `Val::List`, `Val::Int`) rather than opaque byte streams, or
2. it requires direct access to the shell runtime (`Env`, working directory, capabilities, or job control).

### handler signature

all builtins implement the `BuiltinHandler` signature (`crates/fshell-engine/src/lib.rs`):

```rust
Arc<dyn Fn(
    Option<PipeStream>,      // Upstream input stream (if piped)
    Vec<Val>,                // Evaluated argument list
    &Env,                    // Runtime environment reference
    PipeSender,              // Downstream output channel
    Option<Span>,            // Call-site span, with its source, for diagnostics
) -> Result<(), Diagnostic> + Send + Sync>
```

builtins are registered into the environment at startup via `fshell_builtins::init(&env)` or dynamically via `env.register_builtin(name, handler)`.

### command specifications

a builtin registered with `env.register_command(&SPEC, handler)`, or `env.register_async_command` for a handler that is a future, is described by a `CommandSpec` (`crates/fshell-engine/src/command/`): its name and aliases, summary, description, examples, signature (flags, operands, subcommands, and whether a subcommand may be left out) and runtime contract (whether it reads records, bytes or either, whether it is a query, the record fields it emits with the kind of value each holds, and which invocations stay with a utility it shares its name with). the shell parses the arguments by the signature before the handler runs, so the handler receives `Arguments` instead of `Vec<Val>`, `--help` prints the specification, and arguments the signature does not admit fail with its usage. a builtin that shadows a utility hands every invocation its signature does not admit to the utility. builtins are moving to specifications command by command; `Env::command_specs` lists the ones that have one.

---

## navigation & directory stack

### `cd`
changes the current working directory and updates `$PWD`, `$OLDPWD`, and the frecency database.

```fsh
cd /usr/local/bin
cd -            # switch to previous directory ($OLDPWD)
cd ~            # switch to home directory
```

### `pwd`
prints the absolute path of the current working directory.

### `z` / `zi`
jumps to the directory `cd` visited most often and most recently whose path contains every keyword. visits are kept as JSON in `frecency.db` under the config directory (`$FSH_Z_DB_PATH` overrides it), and a directory that no longer exists keeps its record but is never offered or jumped to. `z` with no keywords lists the best-ranked directories as `path`/`score` records.

```fsh
z fshell        # jump to highest-scoring match containing "fshell"
zi              # open interactive fuzzy selector for frequent directories
```

### `pushd` / `popd` / `dirs`
manages the shell directory stack:
- `pushd <dir>`: pushes the current directory onto the stack and switches to `<dir>`; with no directory it swaps the current directory with the top of the stack.
- `popd`: pops the top directory off the stack and switches to it.
- `dirs`: prints the current directory followed by the stack on one line, or with `-v` one numbered entry per line.

`pushd` and `popd` print the stack they leave, as `dirs` does.

---

## environment & configuration

### `export`
exports variables to the commands the shell runs: `NAME=VALUE` sets and exports, a bare `NAME` marks it for export, and with no arguments it lists the environment as `env` does. `-U` also saves the variable so every new shell starts with it.

```fsh
export EDITOR="vim"
export PATH="/custom/bin:$PATH"
```

### `env`
lists the exported environment as one record per variable, with its `key` and `value`. running a command in a modified environment (`env FOO=1 cmd`), and any other argument, is the `env` utility's.

### `set` / `unset`
- `set <name>=<val>`: assigns a shell variable.
- `unset <name>`: removes the variable and the function `<name>`; `unset -f <name>` removes only the function. The shell's environment table is the only source of what a child inherits, so unsetting a variable inherited from the shell's own parent removes it from later children and from `printenv`, as for one the script exported.

### `setopt` / `unsetopt`
turns boolean options on or off in this shell (`crates/fshell-engine/src/options.rs`); `--save` also keeps the change for later interactive shells (see [configuration](CONFIGURATION.md#saving-settings-settingstoml)):

```fsh
setopt errexit          # exit on error (set -e)
setopt pipefail         # non-zero exit if any pipeline stage fails
setopt noexec           # parse syntax without executing
setopt quiet_aliases    # silence shadow warnings
unsetopt did_you_mean   # disable "did you mean" suggestions
setopt --save pipefail  # and in every later interactive shell
```

`errexit`, `noexec`, `xtrace` and `verbose` apply to one session and cannot be saved.

### `config`
shows, changes and saves options. a change applies to this shell only unless it is saved to `settings.toml`:

```fsh
config                              # every option, as settings.toml writes it (also: config list)
config get sort_max_items
config set keybinding vi            # this shell only
config set --save sort_max_items 500000
config save theme prompt            # save options' current values
config forget sort_max_items        # later shells use the default again
config reload                       # apply settings.toml and init.fsh again
config tui                          # browse and change options interactively
```

### `load_env_file` / `eval_direnv`
- `load_env_file [path]`: loads key-value pairs from `.env` files.
- `eval_direnv`: executes local `.envrc` policies via `direnv`.

---

## filesystem & file inspection

### `ls`
git-aware directory listing emitting `Val::Map` records with typed fields (`name: String`, `type: String` ("file"/"dir"), `size: Int`, `last_modified: DateTime`, `git_status: String`, `is_executable: Bool`, `is_symlink: Bool`). with `-l` or `-v`, a symbolic link also carries its `target: String`. with `-i` every record also carries `inode: Int`. a listing of several operands, `-R` or `--tree` also carries `directory: String`, the operand spelling an entry is listed under, and `--tree` a `depth: Int`, how far below the operand root the entry was found (the root's own entries are 0). `git_status` is `clean`, `modified`, `new`, `deleted`, `renamed`, `untracked`, `ignored` or `conflicted`, and `null` outside a repository:

```fsh
ls
ls -l /etc
ls | filter type == "file" and size > 1K | sort size desc | @table
ls --tree --exclude node_modules --exclude 'target*' .
```

on a terminal, or with `--color=always`, names are coloured by kind of file: the theme's directory, link and executable colours, under `LS_COLORS` as `dircolors` writes it (file kinds `di`, `ln`, `ex`, `fi`, `pi`, `so`, `bd`, `cd`, and `*suffix` entries, which match in any case and colour only plain files). tab completion colours paths the same way.

In tree mode, repeat `--exclude <glob>` to omit matching directory names and
skip opening or reading those directories. Patterns match each directory's
basename at every depth; `--exclude=<glob>` is also accepted.

`ls --help` lists every option. An option `ls` does not implement, such as
`-F` or `--sort=extension`, is handed to the `ls` on PATH with the whole
command line; the `ls` shims the interactive shell deploys do the same, by
replacing themselves with the next `ls` on PATH that is not a shim. Feeding a
pipeline, `ls` emits `permissions` only with `-l` or `-v`, and the same options
add `links`, `owner`, `group` and a symbolic link's `target`. At a terminal a
`sort` on another field forces the long form, so the records it draws carry
those fields even without `-l`; a pipeline that ends in text or JSON — `@table`,
`@csv`, `@text`, a redirection, another command — orders nothing by that form
and gets them only from those options.

At a terminal every listing is drawn from those records. A simple listing is a
grid filled down each column, then one blank line and a summary of the
directories, files and total size; a listing already ordered directories first
(`--group-directories-first`) is drawn as the directories' grid, one blank
line, then the files' grid. `-1`, `--format=single-column` and `-i` show
one entry per line with the same summary, and `-i` writes the inode before the
name, in the long form too. `ls -l` and `ls -v`, and any pipeline in
which every record carries `permissions`, use the long form instead: the type
character and permissions, the link count, owner and group, the humanised size,
the time, the git code and the name with `-> target` for a symbolic link.
`limit` and `filter` keep either form, `sort name` keeps it too, and a `sort` on
another field always uses the long form so the column it ordered by stays
visible; those records carry no link count, owner or group, so the long form
leaves those columns out. `map`, `mark`, `count`, `traverse` and a boundary
operator leave the records to the generic record table.

Several operands are listed in the order they were given, one group per
operand under a heading naming the operand (`one:`) and one blank line between
groups; each group takes the grid, the one-per-line form or the long form its
words ask for, and the summary appears once, after the last group. `-R` lists
the whole walk one entry per line, named relative to the operand (`sub/file`),
and groups it under those headings when more than one operand is given; a
heading for a single operand is left out, as the operand is the only group
there is. `--tree` shows the operand spelling once as the root, then every entry
of the walk in the order the walk reads it — each directory's entries straight
after it, before the next of its siblings — indented two spaces for each level
`depth` counts, with the markers of the one-per-line form and no box glyphs,
then the summary. It
descends the `--depth` levels it is given, 20 by default and never more than
128. A link to a directory operand is listed by its contents, as it is when read
directly, unless `-l` or `-d` describes the link itself; `-d` lists the operand
itself instead of what it holds, so `-Rd` prints the operand once. An operand
that cannot be read is reported while the rest are still listed, and the exit
status is nonzero.

Read directly — piped to a utility, redirected, or in a shell that does not
present records (the POSIX contract) — `ls` writes what the host's `ls` prints:
operands are shown as they were spelled, files first and then each directory in
turn, ordered by the sort options; a simple listing going to a terminal is drawn
in columns fitted to the terminal's width, with `--icons` marking each entry,
and one going to a pipe is one entry per line; `-i` puts the inode before the
name; a heading `name:` and a blank line separate
directories when there are several operands or with `-R` (subdirectories are
spelled `name/sub`); `--tree` is drawn as the host draws it, with the `├──` and
`└──` box glyphs; `-d` lists a directory itself; `-a` includes `.` and `..`; a
symbolic link to a directory is listed by its contents unless `-l` or `-d` is
given; `-t` orders by nanosecond mtime; and a long listing opens with `total`
only for a directory's contents. An operand or a subdirectory that cannot be
read is reported on stderr while the rest is listed, and the exit status is 1.
The long form follows the host's column order, with the git code after the
permissions and before the link count.
Names are escaped only at a terminal; elsewhere they are written as their bytes,
as `ls` does. As records feeding a pipeline, `.` and `..` are never entries; at
a terminal `-a` lists them, as the direct listing does.

### `git`
answers `status`, `branch`, `head` and `log` from the repository directly, without starting git, as records for the shell to consume: a pipeline, a capture such as `$(git log)`, or an assignment. read as they are, with nothing consuming them, `git status`, `git branch` and `git log` are git's own, full messages, colours and pager included; `git head`, which git has no counterpart for, prints its record, and `git log 5`, a count git does not accept, prints what `git log -n 5` would. every other subcommand and every flag it does not implement belongs to the `git` on PATH, so `git commit`, `git push` and `git status --porcelain` keep the utility's own output.

```
git status   path String, status String, staged String, worktree String
git branch   name String, current Bool, ahead Int, behind Int, oid String, short String
git head     branch String, label String, oid String, short String, detached Bool
git log      oid String, short String, author String, email String,
             time DateTime, subject String, message String, parents Int
```

`log`'s `time` is the author date, the one `git log` shows as `Date`. `status` separates the change staged between HEAD and the index from the change between the index and the worktree — the two columns `git status --short` prints. Ignored paths are not changes and are not reported.

```fsh
git status | filter worktree == "modified"
git status | filter staged != "" | map path
git log 5 | map short author subject
git branch | filter ahead > 0
```

### `du`
measures the space each path occupies. one directory is read per scan and its entries are stat'ed through the directory descriptor, sibling directories are measured in parallel, and multiply-linked files are counted once — so a walk costs one `open` per directory and one `stat` per entry.

at a terminal it shows those records as a table, every field in its column and sizes humanised; `-k` and `-b` name the unit their numbers are in, so the table keeps those byte counts exact. read directly — redirected, or in a shell that does not present records — it prints `size<TAB>path` after the entries below each directory, as `du` does, in 1K blocks — the GNU convention, where macOS `du` prints 512-byte blocks — with `-h` for `4.0K` and `-b` for exact bytes. a pipeline receives one record per directory, in the same order and including entries that share an inode with another path (their `size` is 0, as with `du`):

```
path      String   the path as the argument spelled it
type      String   "dir" or "file"
size      Int      bytes for this path and everything below it
own       Int      bytes for this path alone
files     Int      files in the subtree
dirs      Int      directories below this one
size_human String  only with -h
```

```fsh
du -sh *                              # one line per entry
du | sort size desc | limit 10        # the ten largest directories
du --exclude node_modules --exclude .git -d 1 .
du -a src | filter size > 1048576     # files over a megabyte
du -c .                               # final total record
```

`-a` reports files too, `-s` only the paths given, `-d N` limits what is reported (the total still covers the whole subtree), `-x` stays on one filesystem, `-L` follows symlinks (cycles are reported, never looped), and `--exclude <glob>` matches a whole path or an entry's own name. A path that cannot be read is reported on stderr and makes the exit status 1; everything readable is still measured.

### `df`
reports total, used and available space and inode counts. with no paths it lists every mount; with paths it reports the filesystem each one lives on. at a terminal it shows the records as a table, every field in its column, sizes humanised and percentages marked. read directly — redirected, or in a shell that does not present records — it prints an aligned table (`-h`, `-i`, `-T` shape it); a pipeline receives one record per filesystem:

```
filesystem     String  device or server
mount          String  mount point
type           String  filesystem type
size           Int     total bytes
used           Int     bytes in use, including reserved blocks
available      Int     bytes writable by an unprivileged process
use_percent    Int     0-100, rounded up like df's Use%
inodes         Int     total inodes
inodes_used    Int     inodes in use
inodes_free    Int     free inodes
inode_percent  Int     0-100, rounded up
read_only      Bool
```

```fsh
df -h
df /var /tmp
df | filter use_percent > 90
```

records always carry every field, so `-h`/`-i`/`-T` never change what a pipeline sees. filesystems that report no size are omitted unless `-a`. on macOS `statvfs` reports one container-wide total shared by every APFS volume, so `used` is the container's, not the sealed system volume's.

### `files`
walks a directory tree, the current directory by default, and emits a record per entry: `name`, `path`, `extension`, `type` (`file`, `dir` or `other`), `size` and `last_modified` (a `DateTime`). it descends up to 20 levels and leaves out entries whose names begin with `.` and everything beneath them.

```fsh
files src | filter extension == "rs" | map path size
```

### `ff`
finds files by predicates on their name, size, type and age, walking each path given (the current directory by default) in parallel. it emits records with `path`, `abs_path`, `name`, `type`, `size` and `modified`; `--paths` emits only paths, `--count` only the total, and `-0`/`--print0` NUL-terminated paths. predicates are `name = GLOB` (or `!=`), `size OP N[kb|mb|gb|kib|mib|gib]`, `modified OP AGE[s|min|h|d|w]` and `type = file|dir|symlink|other`, joined by `and`, with OP one of `<`, `<=`, `=`, `==`, `!=`, `>=`, `>`. other words are paths, and so is everything after `--`. hidden entries and what `.ignore`/`.gitignore` exclude are left out unless `-H`/`--hidden` or `--no-ignore` ask for them; `--sort` orders the output.

```fsh
ff name = "*.rs" and size > 1mb src
ff type = dir and modified < 7d
ff --paths name = "*.log" | xargs rm
```

### `grep`
searches files, directories with `-r`, or its input: the records or bytes a pipeline feeds it, and otherwise standard input. run alone at a terminal with no file, it searches the current directory recursively. files named as operands are reported in the order they are named; a recursive search reads files in parallel (`-j`) and reports them as they finish unless `--sort` orders them by path, and skips hidden files and what `.gitignore` excludes unless `--hidden` or `--no-ignore` say otherwise. feeding a pipeline, a file search emits a record per line with `file`, `line`, `offset`, `text` and whether it `matched`; a record piped in is matched by its values and passed on whole. the exit status is 1 when nothing matched. `grep --help` lists the options it implements (`-e -E -F -i -w -x -v -n -H -h -c -q -l -L -m -A -B -C -r -R -a -j`, `--hidden`, `--no-ignore`, `--sort`, `--encoding`, `--stdin`, `--structured`, `--text-output`); any other option, such as `-o` or `-P`, is handed to the `grep` on PATH.

```fsh
grep -rn TODO src
ps | grep -i fsh
```

### `mkdir` / `touch` / `cat`
- `mkdir [-p] <path>`: creates directories.
- `touch <path>`: updates access/modification timestamps or creates empty file.
- `cat [files...]`: streams file contents or standard input.

### `undo`
- `undo`: puts back the files the most recent command line wrote through a `>`, `>>`, `>|` or `<>` redirection, removes the ones it created, and prints `restored`, `truncated` or `removed` with each path. Each `undo` reaches one line further back.
- The journal is `<config dir>/undo`, one step per line typed at the prompt or `-c` command, and keeps the last 50 steps. Scripts are not journaled. The redirections of child shells (POSIX subshells and background lists) join their parent's step.
- If any of a step's files has changed since the command finished, `undo` fails and changes none of them.
- `undo --list` changes nothing: it emits one record per step `undo` can reach, newest first, with its `command`, its `files` (each a `path` and the `action` undoing would take: `restore`, `truncate` or `remove`) and the files `changed` since by anything but a newer step, which keep `undo` from reverting it.
- At the interactive prompt, a line that overwrites a file holding something is followed by a note naming it: `↶ overwrote names.txt · `undo` puts it back`. Creating a file or appending to one leaves no note.

```fsh
undo --list | limit 1                 # what the next `undo` would do
undo --list | filter changed != [] | map command changed   # the steps something else changed
```

### `head` / `tail` / `uniq`
- `head [-n N]`: yields the first `N` records or lines.
- `tail [-n N]`: yields the last `N` records or lines.
- `uniq`: filters adjacent duplicate values from the stream.

---

## process management & job control

### `ps`
lists your processes as records (`pid`, `ppid`, `user`, `cpu` as a percentage, `rss` in kibibytes, `vsize` in bytes, `state`, `command`, `args`, `comm`, `nice`). `-a`, `-A` or `-u` lists every user's and `-p PID` only those named; any other form, such as `ps aux` or `ps -o`, is the `ps` utility's:

```fsh
ps | filter cpu > 10.0 | sort cpu desc | @table
```

### `jobs` / `fg` / `bg` / `disown`
manages asynchronous background jobs:
- `jobs`: lists all active background jobs with IDs and statuses.
- `fg [%id]`: brings a background job to the foreground.
- `bg [%id]`: resumes a stopped job in the background.
- `disown [%id]`: detaches a job from the shell's lifecycle.

### `kill`
sends signals to processes by PID or job ID.

```fsh
kill -9 1234
kill -s SIGTERM %1
```

### `wait`
waits for background processes or jobs to complete.

### `sleep`
pauses execution for a duration: seconds, or a number with an `ms`, `s`, `m` or `h` suffix (`10s`, `500ms`, `2m`). a duration it does not take, such as GNU's `1d`, is the `sleep` utility's.

### `exec`
runs a command in place of the shell, which ends with the command's status and runs nothing after it. in a pipeline or a capture the command runs as that stage instead, and the shell continues. `exec` alone does nothing.

### `command`
runs the program a name resolves to on PATH even when a function, alias or builtin shares the name: `command ls -F` is the system `ls`. it accepts no options in the native engine; the POSIX engine's `command` keeps `-v`, `-V` and `-p`.

---

## data streams & transformation

### `json`
parses JSON input and selects values with a jq-like path:

```fsh
cat payload.json | json '.users[0].name'
ps | json '.cpu'
```

the input may be a whole document, line-delimited values, or typed pipeline
values. paths are built from `.field`, `[n]` (negative indexes count from the
end) and `[]` (iterate). a path that does not exist selects `null`; a selected
array spreads into one pipeline item per element; a malformed path is an error.

### `csv`
parses its input as one CSV document, whether it arrives as text records or as bytes from a utility, and decodes it as [`@csv`](PIPELINES.md#csv) does. it emits each record as soon as its line is read.

### `diff`
compares two files line by line and emits a record for each line that differs: `type` (`removed` for the first file's line, `added` for the second's), `line_number` and `content`. reading standard input (`-`) and every flag are the `diff` utility's.

### `select`
lets you choose interactively among its arguments and the items arriving from the pipeline, filtering as you type, and emits the choice (`-m` for several). `-p` sets the prompt, `--height` the rows it takes, and `--fullscreen` uses the whole screen.

### `string`
text operations in fish's order: the operation's own operand first, then the
strings, each element of a list being one. without strings it operates on each
record of the input, and on each line an external command writes. it emits one
result per string:

```fsh
string upper hello                    # HELLO
string lower HELLO                    # hello
string trim "  data  "                # data
string split , "a,b,c"                # ["a", "b", "c"]
string length antigravity             # 11
string contains world "hello world"   # true
string starts-with he hello           # true
string sub -s 2 -l 3 abcdef           # bcd (1 is the first character, -1 the last)
echo "a,b" | string split ,           # the input's records are the strings
```

### `chart`
groups the records it is given, from the input or as a list operand, by the
field `--by` names, and draws one bar per group: the sum of the `--val` field,
or with `--count` how many records the group has. `--type table` draws a table
of the groups and their values, and `--type histogram` buckets the numeric
values of `--val`, or of `--by` when `--val` is absent. `--sort asc` orders the
groups ascending (descending unless given), and `-n`/`--limit` keeps the first
N. the bars fit the terminal's width, and the output is text, not records.

```fsh
ps | chart --by user --val cpu -n 5     # the five users using the most CPU
ls | chart --by type --count            # how many entries of each type
```

---

## shell introspection & assistance

### `help`
displays documentation for built-in commands and syntax topics. a command is documented by its specification, so `help setopt`, `help setopt -v` and `help setopt --examples` print what `setopt --help` prints; pipeline stages, language constructs and concepts have topics of their own. a command's help reads as its name and summary, its `Usage:`, its examples, its description, its `Arguments:` and its `Commands:`. a command whose output is records declares at least one example, and the example shows the line to type and what it teaches; the specification suite runs every one of them except `out --back 2`, which only an interactive shell has because it reaches the session's kept results, so an example help prints is one the shell accepts. `help` and `--help` wrap the text to the terminal's width on word boundaries at a terminal, and at 80 columns anywhere else; only `help` opens it in the pager, and only when it is taller than the screen. every listing (`-q`, `-t`, `-a`, `--category`, `--search`) and the structured output cover both:

```fsh
help
help filter
help setopt
help -c builtins -q
```

### `which` / `type`
- `which <name>`: finds the binary path of an external command.
- `type <name>`: introspects a name, identifying whether it is a builtin, alias, user function, keyword, or external executable.

### `lint`
checks a file, or source text when the argument names no file, without running it, and reports what would not run as written as advisory diagnostics (`FSH-LNT-*`). a policy entry for a code decides whether its diagnostic is shown, silenced or treated as a failure (`error_policy`). the interactive shell runs the same checks on each line it parses, before the line's commands run, so a record that repeats a key is reported as a warning instead of silently keeping its last value.

```fsh
lint script.fsh
config set error_policy { "FSH-LNT-002": "deny" }
```

### `explain`
explains diagnostics rather than pipelines: `explain` describes the most recent
error with its source, `explain FSH-TYPE-001` a code's metadata, description,
related codes, documentation link and, when the session last failed with that
code, the occurrence itself, and `explain --list` one complete record per live
code. a retired code explains why it left and what replaced it, and an unknown
one is an invalid argument.

```fsh
explain FSH-TYPE-001
explain --list | filter category == "syntax"
```

`fsh --explain CODE` answers the same question without starting a shell: it
reads no configuration, sources nothing and never runs a script, so it is safe
in an editor or a CI job.

### `reload`
returns the saveable options to their defaults and applies `settings.toml`, `functions/` and `init.fsh` again (as `config reload`), or with `--full` replaces the shell process with a fresh `fsh` that keeps its variables, functions, capabilities, hooks, options and directory. it refuses while a job the shell still owns is running or suspended, naming the jobs, and asks nothing: wait for the job, end it with `kill %1`, or `disown` it to keep it running across the restart. `-b`/`--build` (with `-d`/`--build-debug` or `-r`/`--build-release` to choose the profile, as in `-br`) first rebuilds fshell from its source tree with cargo.

### `alias`
defines or lists command aliases in this shell; `--save` also keeps the definition for later interactive shells:

```fsh
alias g="git"
alias ll="ls -l"
alias --save ll         # save the alias ll as defined now
alias -d ll --save      # remove it here and from later shells
```

the POSIX frontend reads the same alias table: `alias name=value` there defines the alias for both engines, and each substitutes it at command words in its own syntax (see `docs/POSIX-COMPATIBILITY.md` for when a definition takes effect).

a command-position alias also expands in the line editor when you type the space after it, so you can see the real command before running it (see `expand_aliases` to turn it off).

a call's arguments reach the expansion as one word each, holding exactly their text and quoted so no expansion, glob or word splitting applies; a structured value arrives as its text.

### `hook`
runs a function on a shell event: `precmd`, `preexec`, `chpwd`, `exit`, or a signal such as `INT` or `SIGWINCH` (case-insensitive, with or without `SIG`). `hook` lists every hook and `hook -d EVENT FUNCTION` removes one. `--save` keeps the registration (or the removal) for later interactive shells, whose startup needs the function from `funcsave` or `init.fsh`:

```fsh
hook chpwd update_status_bar
funcsave update_status_bar; hook --save chpwd update_status_bar
```

### `doctor`
runs one check per subsystem and reports what is broken. every check reads state only; nothing is repaired, so running `doctor` never changes what it reports.

```
check      String  binary, config, history, frecency, path, login-shell,
                   terminal, environment, capabilities, sandbox
status     String  "ok", "warn", "fail" or "skip"
detail     String  what was found
hint       String  what to run when the status is a problem, else empty
```

```fsh
doctor                                  # full report and a summary
doctor -q                               # only what needs attention
doctor | filter status == "fail"        # in a startup script or health check
```

a terminal prints aligned lines and a summary; a pipeline receives records. the exit status is 1 when at least one check fails, 0 otherwise — a warning alone is not a failure.

### `profile`
times the commands, functions and subsystems the shell runs while profiling is on. `profile` alone turns it on, or once it is on reports the calls, self and total time and share of load of everything measured, heaviest first; `-t`/`--tree` reports a call tree instead.

```fsh
profile on              # start measuring
profile --tree          # the call tree so far
profile off             # stop, keeping the measurements
profile reset           # discard them
```

### `prompt`
arranges the segments of the left and right prompt. `prompt` alone, or `prompt tui`, opens the interactive customizer, which saves to `prompt.toml` in the configuration directory.

```fsh
prompt show                     # each side's segments and their style
prompt list                     # each segment's type, colours and emphasis
prompt export                   # the configuration as TOML
prompt add time right           # append a segment (side: left/l or right/r, left by default)
prompt remove 2                 # remove by position from 1, or by type: prompt remove git_status
prompt reset                    # the default segments
prompt reload                   # read prompt.toml again
```

`prompt reload` reads `prompt.toml` again and replaces the segments the session is drawing with it, so `prompt add`, `prompt remove` and `prompt reset` edits that were never saved are discarded; with no `prompt.toml` the layout returns to the default one, which is what a session starts with. A file that cannot be read or does not parse is reported as a configuration error naming it, and the session keeps the segments it already has. The exit status is 2 when there is such a file.

### `theme`
shows and switches colour themes: the built-in ones and the TOML files in the `themes` directory of the configuration directory.

```fsh
theme                   # "Active theme: <name>"
theme show              # the active theme's name (also: theme current)
theme list              # one record per available theme (also: theme ls)
theme set nord          # switch; with --save also for later shells
theme preview nord      # use until the next command
theme export [nord]     # a theme, the active one by default, as TOML
theme diff nord dracula # the colours they set differently
```

### `session`
an interactive shell saves its state as a session when it exits: variables, functions, capabilities, hooks, options and the directory. resuming one starts a nested `fsh` in that state, and leaving it returns to the shell that resumed it.

```fsh
session                 # choose a saved session and resume it (also: session resume)
session resume ID       # resume that session
session list            # the saved sessions
session save work       # name this shell's session in the list
session rename ID NAME
session delete ID
```

### `history`
queries the command ledger: every command the shell ran, with its duration, exit
status, working directory and where it came from. The ledger lives in
`<config dir>/history.db` and records prompt lines, `-c` invocations, scripts
and POSIX programs, so it is an audit trail rather than only a recall list.

```fsh
history                              # fullscreen explorer when interactive
explorer keys: Enter runs, e edits, Ctrl-R cycles the filter, Esc quits

history --limit 20                   # as records, for a pipeline
history --stats                      # totals, success rate, most used
history --cwd                        # this directory
history --session --limit 50         # this shell session
history --host --global              # this machine; --global overrides --cwd and --session
history --exit 1 --limit 10          # the last ten failures
history foo                          # commands containing "foo"
```

`history` emits one map per entry with `id`, `command`, `cwd`, `timestamp`,
`duration_ms`, `exit_code`, `hostname`, `username`, `session_id` and
`invocation` (`interactive`, `command`, `script` or `posix`). `duration_ms` and
`exit_code` are null for a command that never reported back — one killed, or
one that replaced the shell process with `exec`.

```fsh
history --global | filter invocation == "command" | sort duration_ms desc | limit 5
history --global --exit 1 | sort timestamp desc | map command | limit 20
```

### `explore` / `inspect`
every session has the command, `-c` and scripts included. at a terminal it
opens the records it receives in the interactive table inspector; where no
inspector opens it changes nothing, passing on what it was given, so a pipeline
with `explore` in it writes exactly what the same pipeline writes without it,
and a byte stream, which carries no records to browse, goes through as it is.
sorting, filtering and hiding columns in the inspector builds a pipeline, and
<kbd>p</kbd> puts the command line that runs it on the next prompt in place of
`explore`, where the session has one: see the table inspector in
`docs/WIDGETS.md`.

```fsh
ls | explore            # then `=` on a `dir` cell, `s` twice on size, `p`
                        # next prompt: ls | filter type == "dir" | sort size desc
```

### `out`
emits a result the interactive session showed earlier, without running its
command again. the shell keeps each result it shows (a pipeline's records, an
expression's value), numbered from 1 for the session: the last 100, up to
64 MiB together. results stay in memory and end with the session, so nothing a
command printed is written to disk.

```fsh
out                         # the last result, like `$_`
out 3 | map name            # result 3
out --back 2                # the result before the last one
out --id 812                # the result of the command `history` lists with id 812
out --list                  # number, id, command, items and size of each kept result
```

a pipeline's records come out one by one, so `out` feeds `filter`, `map` and
`sort` as the original command did. NUMBER, `--back`, `--id` and `--list` each
choose what to emit; giving two is an invalid argument, and a result the session
has not kept is not found. the history explorer shows a kept result beside the
command that produced it.

---

## integrations

### `direnv_init` / `fzf_init`
wire third-party tools into the shell's own hooks and key bindings instead of evaluating the scripts those tools print:

- `direnv_init` hooks `eval_direnv` to `chpwd` and `precmd`, applying the environment direnv allows (or a plain `.env`) whenever the directory changes;
- `fzf_init` binds Ctrl-T (pick a file), Alt-C (pick a directory) and Ctrl-R (history search) in the emacs keymap.

---

## additional builtins

### `sort`

sorts the incoming stream by a column (or by value for scalars):

```fsh
ls | sort size desc
```

a leading flag (`sort -n`) makes the stage an external command instead (see
`PIPELINES.md`). the standalone `sort` builtin sorts its arguments. either
form refuses a record that lacks the field it orders by (`FSH-PIPE-007`),
naming the field and the record.

### `read [-r] [-s] [-p PROMPT] [-t SECONDS] [NAME...]`

reads one logical line from the pipeline feeding it, or else from standard input,
and splits it at `$IFS` into the NAMEs (the last keeps the rest of the line), or
assigns the whole line to `$REPLY`. `-r` keeps backslashes, `-s` does not echo
what is typed, `-p` prompts on stderr at a terminal, and `-t` gives up after
SECONDS, which may be fractional. it outputs nothing; its status is 1 at the end
of input or on a timeout.

### `clear` / `wrap`

`clear` wipes the screen and scrollback; `wrap` clears only the visible screen,
preserving scrollback.

### `self`

the path of the running `fsh` binary, or with `--pid` its process id (an
integer), `--version` its version and build time, or `--info` one record of
everything about it. `self exec ARG...` replaces the shell with a new run of the
same binary.

### completion & keybindings

- `complete COMMAND`: declares what COMMAND's arguments complete to, saved for later interactive shells: a flag (`-s`/`--long`, with `-d` for its description), a subcommand (`-c 'parent name'`), or the choices for operands or a flag's value: words (`-a 'a,b'`), an expression's values (`-a '(EXPR)'`, `-F FUNCTION`, `-C COMMAND`), files (`-f`) or directories (`--dirs`). `complete --erase COMMAND` removes its rules; `complete` alone, or `--list`, emits one record per rule (`command`, `kind`, `context`, `name`, `description`, `choices`).
- `compgen [-f] [-d] [-b] [-c] [-v] [-a] [-W WORDS] [PREFIX]`: emits the sorted candidates starting with PREFIX: files, directories, builtins, variable names, aliases, or the given words.
- `bind` / `bindkey`: show the key bindings as records (`chord`, `kind`, `action`, `mode`), bind a chord to a widget, to text (`--macro`) or to a function (`--function`), remove one (`--remove`), switch keymap (`--emacs`, `--vi`), or list every widget with its chords (`--widgets`). a chord that already runs another action is refused, naming what holds it; `--force` replaces that binding.

### `intent`

runs a *structured* semantic action — the typed shape a small function-calling model is
expected to produce — and validates, renders and (optionally) executes it through the
ordinary shell machinery. See `docs/SEMANTIC.md` for the full design.

```fsh
intent --json '{"kind":"memory_info"}'
intent --file plan.json --run
intent --actions
intent --schema
```

the input is always a typed action, never an arbitrary command string. by default nothing
is executed; `--run` executes after a structural risk check.

## capabilities, sandbox & text replacement

### sandbox & capabilities

builtins for managing the capability security subsystem (see `SECURITY.md`):
- `caps-profile [PROFILE]`: lists the profiles in the nearest `.fsh/caps.yaml`, or grants one.
- `caps-audit`: the audit log of every capability decision; `caps-audit list` emits one record per capability held (`index`, `capability`), `caps-audit revoke N` revokes one, and `caps-audit clean` forgets the saved grants.
- `strict on`, `strict off`, `strict COMMAND ARG...`: enforce capabilities for the session, stop, or enforce them for one command.
- `sandbox [--read-only-system | --isolated | --monitor | --allow-all] [--allow-path PATH] [--deny-path PATH] COMMAND ARG...`: runs an external command under Landlock (Linux) or Seatbelt (macOS); system directories are read-only and the network stays open unless `--isolated` closes it. Without a mode flag the confinement is `read-only-system`.
- `unsafe COMMAND ARG...`: runs an external command with no kernel confinement; the destructive-command guard still applies.
- `fs-read`, `fs-write`, `fs-readwrite PATH`, `net-connect HOST`, `net-all`, `env-read NAME`, `env-write NAME`, `process-spawn`: emit capability values for `with caps(...)`.

### replace

- `replace OLD NEW in GLOB...`: replaces every occurrence of OLD with NEW in
  the files the globs name. each glob is expanded as the shell expands one: a
  glob without wildcards names one file, and only `**` descends into
  directories. without `in`, the file paths arrive on the input. it emits a
  record per file it changes, with its `path` and number of `replacements`;
  `--dry-run` reports them without writing.

---

## posix standard builtins

built-in commands for POSIX compatibility:
- `test` / `[`: POSIX conditional expression evaluation.
- `printf <format> [args...]`: formatted output.
- `echo [-n] [-e] [args...]`: standard string output.
- `true` / `false`: exit with status 0 or 1.
- `trap ACTION CONDITION...`: runs ACTION when the shell receives one of the signals, or with `EXIT` when it leaves; `''` ignores them and `-` restores their default; `trap` alone prints the traps as commands. both engines share the traps (see `POSIX-COMPATIBILITY.md`).
- `funced <name>`: edits a function in `$VISUAL`, then `$EDITOR`, then nano. `funcsave <name>` saves it to `functions/<name>.fsh` in the configuration directory, replacing an earlier one, for later interactive shells; `funcsave --delete <name>` removes the saved file.
