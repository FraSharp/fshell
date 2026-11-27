# fshell pipelines

pipelines are the core execution vehicle of fshell (`fsh`).

unlike traditional unix pipes that pass unstructured byte streams and require brittle text parsing (`awk`, `sed`, `cut`), fshell pipelines stream typed `Arc<Val>` records through asynchronous, bounded tokio channels.

---

## table of contents

- [overview & comparison](#overview--comparison)
- [architecture & channel topology](#architecture--channel-topology)
  - [streaming model & backpressure](#streaming-model--backpressure)
  - [payload representation (`PipelinePayload`)](#payload-representation-pipelinepayload)
  - [representations at the edge](#representations-at-the-edge)
  - [pipeline lifecycles](#pipeline-lifecycles)
- [built-in pipeline stages](#built-in-pipeline-stages)
  - [fields checked before running](#fields-checked-before-running)
  - [`filter`](#filter)
  - [`map`](#map)
  - [`sort`](#sort)
  - [`grep`](#grep)
  - [`mark`](#mark)
  - [`count`](#count)
  - [`limit`](#limit)
  - [`traverse`](#traverse)
- [external command disambiguation](#external-command-disambiguation)
- [redirections, heredocs & here-strings](#redirections-heredocs--here-strings)
  - [file & descriptor redirections](#file--descriptor-redirections)
  - [heredocs (`<<`)](#heredocs-)
  - [here-strings (`<<<`)](#here-strings-)
- [boundary serialization operators](#boundary-serialization-operators)
  - [`@json`](#json)
  - [`@yaml`](#yaml)
  - [`@msgpack`](#msgpack)
  - [`@csv`](#csv)
  - [`@text`](#text)
  - [`@table`](#table)
  - [`@bar`](#bar)
  - [`@inspect`](#inspect)
- [exit codes, `pipefail` & error handling](#exit-codes-pipefail--error-handling)
- [performance architecture](#performance-architecture)

---

## overview & comparison

in traditional shells, extracting a column or filtering a table relies on whitespace splitting and external binaries:

```bash
# bash: spawns 3 external processes, fragile column splitting
ps aux | awk '{if ($3 > 50.0) print $2, $11}' | head -n 5
```

in fshell, pipeline stages are language-level keywords operating on structured `Val::Map` items:

```fsh
# fsh: in-process, typed fields, zero process-spawn overhead
ps | filter cpu > 50.0 | map pid command | limit 5
```

advantages:
- **typed fields**: values retain their types (`Int`, `Float`, `String`, `DateTime`). comparisons like `cpu > 50.0` operate on numbers, not strings.
- **no string parsing**: fields are addressed by identifier name (`map pid command`), not column index (`$2`, `$11`).
- **concurrent streaming**: stages run concurrently across tokio tasks. upstream producers stream items to downstream consumers as they become available.
- **unix interop**: boundary operators (`@json`, `@csv`, `@text`) bridge structured streams to external tools seamlessly.

---

## architecture & channel topology

### streaming model & backpressure

each pipeline stage runs in its own spawned `tokio` task connected by bounded `tokio::sync::mpsc` channels:

```
┌──────────────┐    channel(N)    ┌──────────────┐    channel(N)    ┌──────────────┐
│   stage 0    │─────────────────▶│   stage 1    │─────────────────▶│   stage 2    │
│ (producer)   │  Arc<Val> stream │ (transformer)│  Arc<Val> stream │    (sink)    │
└──────────────┘                  └──────────────┘                  └──────────────┘
       │                                 │                                 │
       ▼                                 ▼                                 ▼
  tokio::spawn                      tokio::spawn                      tokio::spawn
```

- **bounded buffer**: default buffer capacity is 100 items (configurable with `config set pipeline_channel_size <N>`).
- **backpressure**: if a downstream consumer (e.g. `limit 10` or a slow disk writer) stops reading, upstream stages automatically pause on `.send().await`, preventing memory exhaustion.

### payload representation (`PipelinePayload`)

channels pass `PipelinePayload` items (`crates/fshell-engine/src/pipeline.rs`):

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

- **`Data(Arc<Val>)`**: structured values wrapped in `Arc` for $O(1)$ zero-copy forwarding between stages.
- **`Bytes(Vec<u8>)`**: raw binary chunks from external subprocess stdout pipes, and from the builtins that write bytes (`printf`, a file read by `cat`, a here-document). A builtin that answers with a line (`echo`, `pwd`) emits a `String` value instead; the two are not interchangeable, and only the bytes form is decoded at an edge.
- **`Control(ControlPayload)`**: stderr text or bytes and diagnostics. control payloads bypass data-consuming stages on one ordered stream per pipeline, so a redirection decides where they go (`2>&1` renders a diagnostic as compact data) without deciding whether the stage failed.

### representations at the edge

a stage declares in its contract what it reads, and the engine converts at the
edge into the stage: `Records` receives values, `Bytes` receives bytes, and
`Either` keeps the representation it was given. nothing else converts a
stage's input; a producer writes what it writes, and the same file is the same
record whoever read it. a redirection that writes to a file encodes what it
writes with the same function and passes the stream it does not redirect on
unchanged.

- bytes become records line by line: a line that is a JSON object or array is
decoded when `json_auto_parse` is on, a line that is not UTF-8 becomes a `Blob`,
and the rest is its text. the last line of a stream needs no newline of its own.
- records become bytes as an external command reads them on its standard input:
`external_text`, a `Blob` verbatim, and a newline after each record.
- a producer that knows how to read its own text may decode it before the edge:
the bridge parses the tables it launched (`ps`, `mount`, `ls -l`, `rg`, `grep`),
because only it knows those grammars. a numeric column is a number there, so
`ps aux | filter cpu > 10.0` compares instead of matching text; a cell that is
not a plain number stays text. a consumer that
reads records still receives records, and one that passes bytes through (`cat`,
`grep`, a boundary operator) receives the bytes exactly as written.
- a stage that names fields refuses a value that is not a record instead of
filling it with `null` (`cat notes.txt | map id` reports `FSH-PIPE-006`).
- `sort` also refuses a record that does not carry the field it orders by
(`FSH-PIPE-007`), naming the field and the record, rather than placing the
record as if its field were `null`.

### pipeline lifecycles

the engine provides three execution modes for pipelines:

1. **`spawn_pipeline_stream(pipeline, env)`**: returns a `PipeStream` receiver that yields items asynchronously as they are produced (used by the interactive REPL to render streaming tables).
2. **`collect_pipeline(pipeline, env)`**: collects all emitted payloads into a `Vec<Val>` (used by variable capture `$| ... |` and command substitution `$( ... )`).
3. **`execute_pipeline(pipeline, env, tx)`**: internal orchestration connecting stages, wiring cancellation tokens, and normalizing redirections.

---

## built-in pipeline stages

pipeline stages are first-class keywords evaluated by the engine.

a stage or boundary operator with nothing before it reads the shell's standard input one line at a time, the way a command would, unless that input is a terminal: `printf 'a\nb\n' | fsh -c count` prints `2`, and `@json < data.json` parses a file.

### fields checked before running

a builtin that answers with records (`ls`, `ps`, `du`, `df`, `files`, `doctor`, `git status`/`branch`/`head`/`log`) declares every field its records may carry, and the kind of value each holds: a quantity of bytes or kibibytes, a count, a percentage (or a percentage of a finite resource, which a display marks as it fills), a date, a flag, a path or text. the shell follows those fields through the stages of a pipeline (`map` replaces them with its columns, `filter`, `sort`, `mark` and `limit` pass them on) and, before any stage starts, rejects a stage that names a field none of the records reaching it carries:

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

the engine writes each cell the way its kind asks, so a field a producer declares as a quantity of bytes is shown humanised whatever it is called, one it declares in kibibytes is shown as the bytes it adds up to, and one it declares as text stays as it is. a timestamp reads as how long ago it was — `just now`, `5m ago`, `3h ago`, `2d ago`, and the date itself beyond a month — and a nested list or record is a marker (`[2 items]`, `{1 field}`) rather than its JSON. a record set whose producer is not one of those builtins is drawn as it always was, where only a field named `size` was a quantity of bytes.

a contract also declares the form its records take at a terminal. `ls` declares a listing, read from its literal words: a grid, the long form with `-l` or `-v`, one entry per line with `-1`, `--format=single-column`, `-i` or `-R`, or the indented tree of `--tree`; every other command defaults to the generic record table, which repeats its header and the rule under it at every screenful of a table taller than the terminal. the listing is followed by a summary of the directories, files and total size, and the long form shows the link count, owner and group when the records carry them, and the inode `-i` reports before the name in its one-per-line form. records that name the `directory` they belong to are grouped under a heading naming the operand (`one:`) when there is more than one such group, and the tree heads its root once and indents each entry by its `depth`. `limit` and `filter` keep the form, `sort name` keeps it, and `sort` on another field forces the long form, without those ownership columns because the records were not asked for `-l` or `-v`. `map`, `mark`, `count`, `traverse` and a boundary operator take the presentation away, so the generic record table renders them as before. a word that only running something can produce leaves the producer's form at its own default. at a terminal `ls` always writes records; a redirected shell that does not present records still receives the bytes the command writes.

the generic record table fits itself to the terminal in three shapes: a box while its columns fit, then the same columns with a rule under the header but no box, and finally one record to a line of its values alone, unlabelled and separated by `·`, where the fields past the last that fits collapse into a trailing `…`. it writes each cell the way the field's kind says, and closes with a caption: how many records the table holds, or, when every record names a `type` its kind counts, how many files and directories and the room they take (`2 files · 1 directory · 3B`). the caption sits under the closing glyph of the box, two columns in, and on a line of its own after the ruled and the stacked shapes.

a single record is drawn on its own as a box of its fields, one field to a row with its name right-aligned and its value left-aligned, and no header band, because the names are the labels. a listing of one entry is a lookup rather than a listing, so no summary follows it.

`@table` is not this rendering: it is a boundary operator that serializes the records as text, and it is described below.

the error is `FSH-PIPE-004`, an engine error: the statement fails with status 1 and a script stops. without the check, such a `sort` orders nothing, such a `map` fills its column with nulls, and such a `filter` drops every record (see step 5 below), so `ls | filter type == dir` would print nothing; the text is written `"dir"`.

where the fields are not known, nothing is checked before running: a producer that is a function, an alias or an external command, a `git` subcommand the builtin leaves to `git`, a producer word that only running something can produce (`git $(…)`), input from outside the pipeline, and every stage after `count`, a boundary operator, `traverse`, a redirection or another command. a `sort` over such records still refuses one that does not carry its field when it runs (`FSH-PIPE-007`). field completion (`ls | map name size | sort <TAB>`) offers the same fields the check uses.

### `filter`

filters records using a boolean condition expression.

```fsh
# filter structured maps
ls | filter size > 1048576 and name ~ r"\.log$"

# filter process list
ps | filter cpu > 20.0 or rss > 1024
```

**execution:**
1. receives `Val::Map` records from the upstream channel.
2. binds map fields as local variables in a scoped sub-environment.
3. evaluates the condition expression (it must be a `Bool`; anything else is a type error).
4. if `true`, forwards `Arc<Val>` downstream; if `false`, drops the item.
5. a record that lacks a field the predicate references as a column is dropped (an identifier that also resolves from the enclosing scope — a function parameter — is not treated as a required column).

### `map`

projects specified fields or computes transformed fields.

```fsh
# project specific fields
ps | map pid command cpu

# project a nested field
echo '{"repo": {"branch": "main"}}' | @json | map repo.branch

# project and compute expressions
ps | map pid (cpu / 100.0)
```

**execution:**
1. extracts field references from each incoming `Val::Map`.
2. evaluates projected expressions against the record's fields.
3. emits a new `Val::Map` preserving column ordering.

a parenthesized projection is a value expression: inside it, bare words name
fields rather than commands, so `(cpu / 100.0)` computes while `cpu` alone is a
field. dotted paths reach nested fields; the emitted column takes the last path
segment, and computed columns are named `col_<index>`.

### `sort`

sorts records by a field name in ascending or descending order.

```fsh
# descending sort
ls | sort size desc

# ascending sort (default)
ls | sort name asc
```

a leading flag (`sort -n`, `sort -k 2`) makes the stage an external command
call instead, per the pipeline-keyword rule.

**execution:**
1. buffers incoming stream items into memory.
2. refuses a record that does not carry the field with `FSH-PIPE-007`, naming the field and the record; a field present with the value `null` is a value and sorts before every other value.
3. applies `cmp_vals` on the target field using `Ustr` key lookup.
4. bounded by `sort_max_items` (default 100,000) to protect against memory exhaustion on infinite streams; past the limit the stage fails with `sort: too many items` and emits nothing, since no prefix of the input sorts to the right answer.
5. emits sorted records downstream.

### `grep`

searches files or filters incoming stream items using a regular expression (`-F` selects literal matching).

```fsh
grep "search"                      # terminal stdin: recursively search cwd
grep --stdin "search"              # explicitly read stdin, including a terminal
grep "ERROR 500" server.log        # search an explicit file
cat server.log | grep "ERROR 500"
ls | grep r"\.tmp$"
```

**execution:**
- with no file paths and terminal stdin, recursively searches the current directory, pruning hidden and ignored entries by default (`--hidden` / `--no-ignore` override this).
- piped or redirected input is filtered instead; an empty pipeline never falls back to searching files. `--stdin` forces stdin filtering and cannot be combined with file paths.
- explicit files retain file-search behavior; explicit directories require `-r` or `-R`.
- invalid regular expressions are errors.
- multiline string values are filtered one line at a time, like byte-stream input.
- maps and lists are matched against textual leaf values, preserving matching records and their types.
- POSIX mode continues to use external grep with its standard behavior.

### `mark`

adds visual terminal annotations to matched rows without discarding non-matching items.

```fsh
cat build.log | mark "WARNING"
```

**execution:**
- matches incoming records against the pattern (regex, else substring).
- matching *textual* values are annotated with a visual marker (`> <text>`) and terminal color when stdout is a TTY.
- structured records are forwarded unchanged, so their shape is preserved for downstream stages.

### `count`

aggregates the incoming stream and emits a single integer `Val::Int`.

```fsh
ls | filter size == 0 | count
```

always emits exactly one value, including `0` when there is no upstream
(`count` on its own). a trailing byte stream line without a newline still counts.

### `limit`

truncates the stream to the first `N` records.

```fsh
ps | sort cpu desc | limit 5
```

**execution:**
- counts emitted items up to `N`.
- immediately drops the upstream channel receiver upon reaching `N`, triggering cooperative cancellation in upstream stages.

### `traverse`

traverses directed graph edges on `Val::ObjectGraph` structures.

```fsh
dependency_graph | traverse "depends_on"
```

> [!NOTE]
> the language has no constructor for an `ObjectGraph` yet, so this stage is
> reserved for values produced by the engine's own graph queries.

**execution:**
- inspects `Val::ObjectGraph` root nodes.
- looks up outgoing edges matching the label.
- emits new `Val::ObjectGraph` records with updated root node pointers.

---

## external command disambiguation

fshell distinguishes built-in pipeline keywords from external binaries using flag lookahead:

```fsh
# built-in pipeline stages:
cat file.txt | sort size desc
cat file.txt | grep "pattern"

# external unix binaries (flag forces external process dispatch):
cat file.txt | sort -n -k 2
cat file.txt | grep -E -i "pattern"
```

if a stage keyword (`sort`, `limit`) is followed by an argument starting with `-`, the parser treats the stage as an external binary call via `fshell-bridge`. `grep` is a builtin rather than a keyword and reaches the same place when a flag needs the real utility.

---

## redirections, heredocs & here-strings

redirections can be placed anywhere in a stage or pipeline.

Redirections are retained in source order and applied within the pipeline
segment they belong to. Descriptor duplication is therefore order-sensitive,
just as it is in POSIX shells: `cmd > file 2>&1` sends both streams to the
file, while `cmd 2>&1 > file` leaves stderr on the original stdout route.
The parser also retains the `|` segment boundary, so `cmd > file | next`
redirects `cmd` whereas `cmd | > file next` redirects `next`.

### file & descriptor redirections

| operator | description | example |
|---|---|---|
| `> file` / `1> file` | redirect stdout to file (overwrite) | `ls > files.txt` |
| `>> file` / `1>> file` | redirect stdout to file (append) | `echo "log" >> app.log` |
| `2> file` | redirect stderr to file | `cargo build 2> errors.log` |
| `&> file` / `>& file` | redirect both stdout and stderr to file | `make &> build.log` |
| `2>&1` | duplicate stderr file descriptor to stdout | `cmd 2>&1 | filter ...` |
| `1>&2` | duplicate stdout file descriptor to stderr | `echo "error" 1>&2` |
| `< file` / `0< file` | redirect stdin from file | `grep "main" < src/main.rs` |

### heredocs (`<<`)

heredocs stream multi-line text into a command or stage:

```fsh
# interpolated heredoc
cat <<EOF > config.toml
[server]
host = "127.0.0.1"
port = $port
EOF

# raw heredoc (no interpolation)
cat <<'EOF' > script.sh
echo "$HOME is not evaluated here"
EOF

# tab-stripped heredoc (strips leading tabs)
cat <<-EOF
	indented line 1
	indented line 2
EOF
```

The body is passed through verbatim apart from the documented transformation:
indentation and the trailing newline are preserved, quoting controls expansion
only, and `<<-` strips leading tabs from every line regardless of quoting. This
matches POSIX shells byte for byte.

### here-strings (`<<<`)

feeds an expanded string into standard input:

```fsh
grep "target" <<< "{payload}"
```

---

## boundary serialization operators

a boundary operator makes the conversion explicit: a stage that reads bytes already receives records encoded at its edge, and these choose the format instead. text in becomes records (a JSON line, a CSV row), and records out become text in that format for the terminal or an external process.

### `@json`

serializes records as JSON:

```fsh
ps | filter cpu > 20.0 | @json
```

when placed upstream of a command, `@json` parses JSON input into typed values:

- a pretty-printed document is buffered until it is complete, so multi-line files parse;
- line-delimited input emits each value as soon as its line arrives;
- a top-level array spreads into one item per element, so downstream stages iterate records:

```fsh
cat users.json | @json | filter age > 30 | map name | @table
```

### `@yaml`

serializes records as YAML documents:

```fsh
ls | limit 3 | @yaml
```

input is assembled into a whole document before parsing, and a
`---`-separated stream yields every document it contains.

### `@msgpack`

encodes records as binary MessagePack payloads (`Val::Blob`):

```fsh
records | @msgpack > data.mpk
```

### `@csv`

formats records as comma-separated values with inferred headers:

```fsh
ps | map pid command cpu | @csv > processes.csv
```

input is assembled into a whole document before parsing, so quoted fields
and records that span lines are handled by the CSV reader. the first record
names the fields and every later record becomes a record of them: a missing
cell is `null` and a cell past the last header is named `_<column>`. a cell
that is empty or `null` decodes to `null`, `true` and `false` (in any case) to
booleans, a decimal number to a number, and anything else to its trimmed text.
a field holding a comma, a quote or a line break is written quoted.

the records are assembled into a whole document before writing too, because
the header is written once and cannot gain a column after a row follows it.
the header names every field the records carry, in the order they first name
it, and a record that lacks a field leaves its cell empty, so no field is
dropped whichever record carries it.

### `@text`

writes the plain text of each incoming value: a record becomes one JSON
object per line, a list one item per line, and every other value its string
form. This is the same rendering a value prints with, never the internal
tagged serde envelope.

```fsh
ps | map pid command | @text
```

### `@table`

serializes records as a table framed by `|`, with a `-` rule under the header. an empty stream renders `(no results)`:

```fsh
ps | sort cpu desc | limit 10 | @table
```

`@table` is a serialization operator, not the table a person is shown: its output is text a later stage can grep, write to a file or feed to an external command. every cell is the value's own text, so a size stays its byte count and a date its timestamp, the header is the field's name, nothing is coloured, and no caption follows the rows. the layout is the simplest that fits: a column that does not fit is dropped and marked `…` rather than the fields being laid out as bare values. at a terminal the table is fitted to the terminal's width, measured behind the session log; redirected or piped it has no width bound and keeps every cell whole. the record table the shell presents a person, by contrast, is drawn from the fields' kinds in a box, a ruled table or the stacked values, and is coloured (see [the presentation of records](#fields-checked-before-running)).

### `@bar`

renders a horizontal terminal distribution bar chart from two-column map records (label and numeric value):

```fsh
ps | map command cpu | sort cpu desc | limit 5 | @bar
```

### `@inspect`

opens the records in the interactive table inspector (see `docs/WIDGETS.md`) at a terminal, and renders a table where there is none:

```fsh
ps | @inspect
```

---

## exit codes, `pipefail` & error handling

### status register

every pipeline execution updates the shell status register (`$?`):
- if all stages succeed, exit status is `0`.
- if a stage fails, its exit status or error code is recorded.

a stage's diagnostic is classified once, from its effective class: an engine failure aborts the statement, a command failure leaves its status (127 when the command was not found, 126 when it could not be executed, 1 for a redirection or a builtin's failure), and an advisory leaves the status alone. `errexit`, `pipefail`, `try --status`, `$?` and `$last_error` all read that one classification, and a configured `error_policy` may deny an advisory into a command failure or allow it into silence before classification sees it.

### `pipefail` option

by default, the exit status of a pipeline is the status of the **last stage**.

when `pipefail` is enabled (`setopt pipefail`), the pipeline fails if **any** stage returns a non-zero exit code:

```fsh
setopt pipefail
false | true     # exit status is 1 (fails due to first stage)
```

### `errexit` integration

when `errexit` (`setopt errexit` / `set -e`) is active, any non-zero pipeline exit status triggers immediate termination of the script or enclosing block unless guarded inside `if`, `while`, `try / catch`, or an `||` condition.

---

## performance architecture

1. **`Arc<Val>` zero-copy channels**: structured values pass between tokio tasks as atomic reference counters. no heap reallocation occurs when streaming maps across stages.
2. **`Ustr` key comparisons**: field resolution in `filter`, `map`, and `sort` performs direct pointer equality rather than hashing string buffers.
3. **channel memory bounds**: bounded channels enforce backpressure at the task level, ensuring memory consumption remains $O(\text{buffer\_size})$ regardless of stream length.
4. **early termination cleanup**: stages like `limit` immediately close channel receivers, propagating cancellation upstream and stopping unnecessary CPU work.
