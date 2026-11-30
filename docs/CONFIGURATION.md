# fshell configuration reference

this document describes fshell (`fsh`) configuration files, shell options, prompt customization, and event hooks.

---

## table of contents

- [configuration directory & file layout](#configuration-directory--file-layout)
- [cli flags & startup options](#cli-flags--startup-options)
- [startup files](#startup-files)
- [shell options](#shell-options)
  - [boolean options (`setopt` / `unsetopt`)](#boolean-options-setopt--unsetopt)
  - [value options (`config set`)](#value-options-config-set)
  - [how errors are written](#how-errors-are-written)
  - [error policy (`error_policy`)](#error-policy-error_policy)
  - [saving settings (`settings.toml`)](#saving-settings-settingstoml)
- [prompt customization (`prompt.toml`)](#prompt-customization-prompttoml)
  - [segment types](#segment-types)
  - [separators & styling](#separators--styling)
  - [sample configuration](#sample-configuration)
- [event hooks (`precmd`, `preexec`, `chpwd`)](#event-hooks-precmd-preexec-chpwd)
- [environment variables](#environment-variables)

---

## configuration directory & file layout

fshell resolves its configuration directory in the following order of precedence:
1. `$FSH_CONFIG_DIR`
2. `$XDG_CONFIG_HOME/fsh` (if `$XDG_CONFIG_HOME` is set)
3. `$FSH_HOME/.config/fsh` or `$HOME/.config/fsh`

```
~/.config/fsh/
├── init.fsh               # your startup script; the shell only reads it
├── settings.toml          # options, aliases and hooks saved with --save
├── .settings.lock         # held by a save that rewrites settings.toml
├── functions/             # functions saved with funcsave, one NAME.fsh each
├── prompt.toml            # segment-based prompt layout & colors
├── history.db             # sqlite command ledger: what ran, where, and how it ended
├── frecency.db            # json directory frecency database (z / zi)
├── undo/                  # what redirections overwrote, for `undo`: the last 50 command lines
├── sessions/              # saved sessions: ID.json of the state, ID.log of the transcript
├── completions.toml       # completions you added with `complete`
├── themes/                # your theme files, one NAME.toml each
├── env_exports.json       # variables saved with `export -U`, read at startup
└── caps.json              # persistent capability tokens
```

---

## cli flags & startup options

`fsh --help` lists the same options; `src/cli.rs` declares them. options come before SCRIPT: everything after it is the script's arguments (`$1`, `$2`, `$@`), and with `-c` the first operand names the command (`$0`). a command line fsh cannot read exits with status 2.

| option | short | value | description |
|---|---|---|---|
| `SCRIPT` | (operand) | path | the `.fsh` or POSIX script to run non-interactively |
| `--command` | `-c` | `COMMAND` | run the command and exit |
| `--strict` | `-s` | | strict capability mode — deny all access unless explicitly granted |
| `--posix` | | | run every program with the POSIX engine (`fshell-posix`) |
| `--native` | | | run every program with the native engine, never the POSIX one |
| `--login` | `-l` | | run as login shell (sources the login profiles; see [startup files](#startup-files)) |
| `--interactive` | `-i` | | run as an interactive shell: `-c` or a script also runs the interactive startup files |
| `--resume[=ID]` | `-r` | `ID`, attached | resume the saved session ID; alone, show the session picker |
| `--explain` | | `CODE` | describe an error code and exit; runs nothing, so it takes no `-c` or `SCRIPT` |
| `--error-format` | | `auto`, `human`, `compact`, `explain`, `json` or `posix` | how errors are written |
| `--no-color` | | | write errors and record tables without colour (sets `error_color` to `never`) |
| `--ascii` | | | draw diagnostic frames and record tables with ASCII instead of Unicode box characters |
| `--no-dym` | | | disable "did you mean" typo suggestions |
| `--suggestion-mode` | | `blocking` or `deferred` | `blocking` asks at an interactive prompt before running the corrected command, `deferred` reports it and offers `e` to edit it at the interactive line editor |
| `--help` | `-h` | | show the options |
| `--version` | `-V` | | show the version |

two whole command lines are internal, written by one fsh for another and never combined with options: `fsh --handoff PATH`, which `reload --full` uses to restore a session from a JSON handoff file, and `fsh --child PATH`, which runs a POSIX subshell or background job from its parent's handoff. `reload --full` refuses while a job the shell still owns is running or suspended, naming the jobs, since the process it replaces is their parent; a disowned job keeps running across the restart.

---

## startup files

a shell started with neither `--login` nor an interactive session (`fsh -c`, `fsh script.fsh`) runs no startup file, so a script behaves the same for every user. otherwise, in this order:

1. an interactive shell applies the options saved in `settings.toml`;
2. a login shell (`-l`, or a program name starting with `-`) sources, with the POSIX engine, `/etc/profile`, then the first of `~/.bash_profile`, `~/.bash_login` and `~/.profile` that exists, then `~/.zprofile`;
3. an interactive shell (a terminal, or `-i`) then sources the host rc files the `host_rc` option names, the functions in `functions/`, defines the saved aliases, sources `init.fsh`, and registers the saved hooks.

`init.fsh` runs last, so what it sets wins over `settings.toml`. a file that fails is reported on stderr with its location, and startup goes on: a host rc file or login profile the way a POSIX shell names it (`PATH: line N: syntax error`), a failure inside `init.fsh` or a saved function with its own code and location, and an entry of `settings.toml` that cannot be applied as an `FSH-CFG-001` diagnostic naming the file (`error[FSH-CFG-001]: PATH: problem` on a pipe). `doctor` reports the same problems without starting a shell.

fsh does not source `~/.bashrc` or `~/.zshrc` on its own: they are usually written for that shell (`setopt`, `autoload`, `shopt`) and fail or misbehave elsewhere. to source one anyway:

```fsh
config set --save host_rc "~/.bashrc"
```

`host_rc` takes absolute paths or paths starting with `~/`, as a list or as one comma-separated text.

`config reload` (or `reload`) returns the saveable options to their defaults, applies `settings.toml` again and sources `functions/` and `init.fsh` again. the login profiles and host rc files are not sourced again, since they typically extend variables such as `PATH` each time they run. `reload --full` instead replaces the shell process, keeping its state, and it refuses while a job the shell still owns is running or suspended, naming the jobs; wait for them, end them with `kill %N`, or `disown` them to keep them running across the restart.

---

## shell options

an option changed with `setopt`, `unsetopt`, `set` or `config set` applies to the current shell only. it is kept for later interactive shells only when you save it (see [saving settings](#saving-settings-settingstoml)). `$options` holds every option and its current value, in every kind of shell:

```fsh
if $options.pipefail { echo "pipelines fail on any stage" }
```

### boolean options (`setopt` / `unsetopt`)

```fsh
setopt errexit      # enable option
unsetopt pipefail   # disable option
```

| option | default | description |
|---|---|---|
| `autocd` | `true` | typing a directory path directly `cd`s into it |
| `pipefail` | `false` | pipeline returns failure if any stage fails |
| `errexit` | `false` | exit immediately when a command or pipeline returns non-zero (`set -e`) |
| `nounset` | `true` | treat unset variable references as errors (`set -u`) |
| `did_you_mean` | `true` | suggest the nearest name when a command is not found, wherever the report is written: every engine, `-c`, scripts and the prompt |
| `expand_aliases` | `true` | expand a command-position alias in the editor when you type the space after it |
| `ascii` | `false` | draw diagnostic frames and record tables with ASCII (the same as `--ascii`; `TERM=dumb` does it too) |
| `json_auto_parse`| `true` | automatically parse JSON in a byte stream into `Val` records when the stage consuming it reads records |
| `status_bar` | `false` | display the inline status panel below the prompt and active overlays in FTUI |
| `confirm_destructive` | `true` | require confirmation for destructive commands (`rm -rf /` etc.) |
| `quiet_aliases` | `false` | suppress warnings when an alias shadows a builtin or user function |
| `welcome` | `true` | print the welcome banner in interactive sessions |
| `nullglob` | `false` | glob patterns matching nothing expand to empty rather than literal pattern |
| `globstar` | `false` | `**` matches across directory separators in POSIX expansion (`shopt -s globstar`); native expansion always does |
| `noglob` | `false` | disable pathname expansion for unquoted command arguments |
| `nocaseglob` | `false` | case-insensitive pathname expansion |
| `noclobber` | `false` | prevent file overwrites via `>` redirection |
| `noexec` | `false` | parse syntax and validate AST without executing |
| `xtrace` | `false` | print commands before execution (`set -x`) |
| `verbose` | `false` | print input lines as they are read |
| `ignoreeof` | `false` | prevent shell exit on `Ctrl+D` (EOF) |
| `autopushd` | `false` | automatically push old directories onto stack on `cd` |
| `histignoredups`| `false` | ignore duplicate consecutive commands in history |
| `cdable_vars` | `false` | treat variable values as directory targets for `cd` |
| `notify` | `false` | report background job status changes immediately |
| `sandbox_all` | `false` | apply default subprocess sandbox to all external commands |

### value options (`config set`)

```fsh
config set pipeline_channel_size 200
config set sort_max_items 50000
config get sort_max_items
config list          # every option, in the form settings.toml takes
```

| option | default | range | description |
|---|---|---|---|
| `pipeline_channel_size` | `100` | 1–100,000 | buffer capacity of inter-stage tokio channels |
| `sort_max_items` | `100000` | 100–10,000,000 | max records buffered in memory during `sort` |
| `stderr_max_bytes` | `1048576` | 1,024–104,857,600 | max bytes retained from subprocess stderr |
| `notify_threshold` | `10` | 1–3,600 | execution duration threshold (seconds) for task notifications |
| `sandbox_mode` | `"read-only-system"` | `String` | sandbox enforcement mode (`off`, `read-only-system`, `isolated`, `monitor`; `deny-all` is read as `read-only-system`) |
| `error_format` | `"auto"`| `String` | error display style (`auto`, `human`, `compact`, `explain`, `json`, `posix`; `graphical` is an alias of `human`) |
| `error_color` | `"auto"` | `auto`, `always`, `never` | colour diagnostics: `auto` on a terminal, `always` even through a pipe, `never` (the earlier `true` and `false` are read as `auto` and `never`) |
| `error_policy` | `{}` | record | the level of each advisory code: `allow` (silent), `warn`, or `deny` (a command failure with status 1) |
| `suggestion_mode` | `"deferred"` | `String` | suggestion behavior (`blocking` asks at an interactive prompt before running the correction, `deferred` reports it and offers `e` to edit it at the interactive line editor) |
| `clear_on_reload` | `"ask"` | `String` | clear screen on reload (`ask`, `always`, `never`) |
| `session_restore` | `"none"` | `String` | resume a saved session at startup (`none`, `auto`, `picker`, `ask`) |
| `theme` | `"default"` | `String` | active syntax highlighting and terminal UI theme |
| `prompt` / `prompt_right` | `""` | `String` | the left and right prompt templates; a set template replaces that side's `prompt.toml` segments and its theme colours, and unset (which is what `config set prompt ''` leaves) renders those segments again |
| `keybinding` | `"emacs"` | `String` | line editor keymap (`emacs`, `vi`) |
| `disabled_builtins` | `[]` | list | builtins to turn off, so a command of the same name runs instead |
| `command_binaries` | `{}` | record | the program a command name runs |
| `host_rc` | `[]` | list | host shell rc files an interactive shell sources at startup |

### how errors are written

one destination chooses one format. `auto` is `human` on a terminal and `compact` everywhere else, so a redirected log is grep-able while an interactive shell still draws the source excerpt. under `auto`, `2>file` is compact and colourless; `2>&1` follows the stdout it joins (human for a terminal, compact for a pipe). `--error-format` and `error_format` override that choice for every destination; a file redirection always writes without colour.

a failure the POSIX layer wrote is written as POSIX text instead of `auto`'s choice, whether the run was `--posix` or auto mode routed it there, and whether it happened on its own or in a pipeline stage. the wording is that layer's own, so one failure reads the same wherever it happens. an explicit `--error-format` still wins.

```fsh
fsh --error-format json build.fsh      # one JSON object per diagnostic, for an editor
fsh --error-format human build.fsh     # the framed report, even through a pipe
config set --save error_format compact # scripts and CI stay one line per failure
```

`error_color` is `auto` by default: colour only on a terminal, never when `NO_COLOR` is set, and never on a terminal whose `TERM` is `dumb`. it colours diagnostics and the record tables the shell presents. `ascii` (or `--ascii`) selects ASCII box drawing for reports and record tables that need it, and `TERM=dumb` selects it too. `always` colours a pipe too, but `NO_COLOR` still wins; `never` is `--no-color`. the saved spelling accepts the earlier booleans: `true` is `auto`, `false` is `never`.

the human report trims a source line wider than the terminal around its label, keeping the marker under the text it points at; messages and help are never wrapped. the width comes from `COLUMNS`, then the terminal's own width, then 100 columns. JSON output does not depend on any of it: it is one line per diagnostic, always with `schema_version`, the record and a deterministic `rendered` report at width 100.

### error policy (`error_policy`)

the linter's diagnostics and any future advisory code can be configured by code. only a code whose default class is advisory may appear: an engine or command failure is not a setting, and naming one is `FSH-CFG-001`.

```fsh
config set error_policy { "FSH-LNT-002": "deny" }   # a trailing pipe fails the command
config set error_policy { "FSH-LNT-002": "allow" }  # and is silent
config set error_policy {}                          # every advisory code at its default
```

the change applies to this shell; `config set --save error_policy ...` keeps it for later shells.

### saving settings (`settings.toml`)

nothing you type changes a later shell until you save it. `--save` applies a change here and saves it for every later interactive shell:

```fsh
setopt --save pipefail                 # also: unsetopt --save
config set --save sort_max_items 500000
config save theme prompt               # save the current values of options
config forget sort_max_items           # later shells use the default again
alias --save ll = ls -la
alias --delete ll --save               # remove it here and from later shells
hook --save precmd stamp
funcsave stamp                         # functions/stamp.fsh; funcsave --delete stamp
theme set --save nord
```

saved options, aliases and hooks live in `settings.toml`:

```toml
[options]
pipefail = true
sort_max_items = 500000

[aliases]
ll = "ls -la"

[hooks]
precmd = ["stamp"]
```

an option saved at its default value is removed from the file, so it follows the default from then on. `errexit`, `noexec`, `xtrace` and `verbose` describe one session and cannot be saved. each save rewrites only the entries it names, under a lock and by atomic replacement, so shells saving at once all keep their change and comments you add to the file survive. a `settings.toml` that does not parse is reported at startup and never overwritten: saving fails until it is fixed or removed. `config tui` saves what you change on its screen the same way.


---

## prompt customization (`prompt.toml`)

fshell features a modular, segment-based prompt engine configured in `~/.config/fsh/prompt.toml`. With no file there the layout is the default one, which is what a session starts with. A file that cannot be read or does not parse is named at startup, which then uses the default layout; `prompt reload` names it too, keeps the segments the session already has and exits 2. A `prompt reload` that reads the file replaces the layout the session is drawing with the file's, so `prompt add`, `prompt remove` and `prompt reset` edits that were never saved are discarded.

a template set with `prompt` or `prompt_right` wins over `prompt.toml` for its side: that side is the template, its segments are not rendered and the theme colours do not reach it, so while one is set the `prompt` segment commands (`add`, `remove`, `reset`, `reload`, `tui`) change nothing visible on that side, and `prompt show`, `prompt list` and `prompt export` keep reporting what is configured rather than what is drawn. The two options are the `FSH_PROMPT` and `FSH_PROMPT_RIGHT` variables, so `config set prompt ...` and `FSH_PROMPT=...` write the same setting. An empty template (`FSH_PROMPT=""`) draws a blank side; unset, the side draws its `prompt.toml` segments. An option's empty value is its default, so `config set prompt ""` and `config reset` unset the variable. A template understands `{user}`, `{pwd}`, `{branch}`, `{exit_code}` (green or red) and `{exit_code_raw}`, `{duration}` (empty under a second) and `{duration_raw}` (milliseconds), `{duration_human}`, `{duration_ms}`, `{jobs}`, `{timestamp}` (`HH:MM:SS`), `{timestamp_full}` (`YYYY-MM-DD HH:MM:SS`), `{shlvl}` and `{spinner}`; any other braces are left as written.

### segment types

segments can be arranged across left, right, or multi-line prompts:

| segment | description |
|---|---|
| `User` | current user login name |
| `Host` | the machine's name: `HOSTNAME` from the environment, or the system's own |
| `Pwd` | current working directory (`shorten` writes a leading `HOME` path as `~`) |
| `GitBranch` | active git branch name or detached HEAD SHA |
| `GitStatus` | git worktree indicators (dirty, staged, ahead, behind, stash) |
| `ExitCode` | status code of previous command (shown conditionally on failure) |
| `Duration` | execution duration of last command (if exceeding threshold) |
| `Jobs` | number of active background jobs |
| `Char` | prompt character (e.g. `>` or `#` for root) |
| `Time` / `Date` | current time or date formatted with chrono |
| `Venv` | active Python virtualenv environment name |
| `Aws` / `Kube` | active cloud credentials or kubernetes context |
| `Shlvl` | current subshell nesting level |
| `Custom` | arbitrary shell expression or script evaluation |

### separators & styling

segments support powerline glyphs and color styling:
- **separator styles**: `Arrow`, `Chevron`, `Flame`, `Pipe`, `Slash`, `Dots`, `None`, `Custom(String)`
- **fields every segment accepts**: `fg`, `bg`, `bold`, `italic`, `prefix`, `suffix`, `separator_style`, `show_only_in_repo`, `hide_on_success`, `hide_when_clean`, `hide_under_ms`
- **fields particular to a type**: `text` (`Text`, and `Separator` for its glyph), `shorten` (`Pwd`, writing a leading `HOME` path as `~`), `command` (`Custom`, the command whose output the segment renders)
- **hiding**: `hide_on_success` hides the segment after a successful command, `hide_when_clean` when the worktree is clean, `hide_under_ms` when the last command took fewer than that many milliseconds, and `show_only_in_repo` outside a repository. A `prompt.toml` that still says `hide_on_zero` loads with that name as `hide_on_success`; `left_separator`, `right_separator`, a segment's `separator` and `refresh_ms` are read and ignored, because no part of the prompt ever used them.

### sample configuration

```toml
[[left]]
type = "Pwd"
fg = "#ffffff"
bg = "#3b82f6"
prefix = " "
suffix = " "

[[left]]
type = "GitBranch"
fg = "#000000"
bg = "#10b981"
prefix = " "
suffix = " "
show_only_in_repo = true

[[left]]
type = "Char"
fg = "#3b82f6"
bg = "None"

[[right]]
type = "Duration"
fg = "#f59e0b"
bg = "None"

[[right]]
type = "ExitCode"
fg = "#ef4444"
bg = "None"
hide_on_success = true
```

---

## event hooks (`precmd`, `preexec`, `chpwd`)

hooks execute custom functions on specific lifecycle events. a hook registered with `hook` lasts for the session; `hook --save` keeps it for later interactive shells, whose startup needs the function defined by `funcsave` or in `init.fsh`:

```fsh
# ~/.config/fsh/init.fsh

# executed before rendering the prompt
fn on_precmd {
    # refresh status indicators
}
hook precmd on_precmd

# executed before a command runs
fn on_preexec {
    # start timer or audit logging
}
hook preexec on_preexec

# executed whenever working directory changes
fn on_chpwd {
    # auto-list or direnv check
}
hook chpwd on_chpwd
```

you can also register signal hooks using the language-level `on` statement:

```fsh
on exit {
    echo "cleaning up..."
}
```

---

## environment variables

| variable | description |
|---|---|
| `FSH_CONFIG_DIR` | overrides base directory for configuration files |
| `FSH_CACHE_DIR` | overrides directory for cached AST and temporary files |
| `FSH_HOME` | overrides root home directory for fshell |
| `FSH_PROMPT` | the left prompt template, the same setting as the `prompt` option |
| `FSH_PROMPT_RIGHT` | the right prompt template, the same setting as the `prompt_right` option |
| `FSH_KEYBINDING_MODE` | sets editor keymap (`emacs` or `vi`) |
| `FSH_STATUS_BAR` | enables/disables the inline status panel (`1` or `0`) |
| `FSH_CNF_DEBUG` | enables verbose debug logging for "did you mean" resolution |
| `FSH_TRACE_FILE` | appends opt-in startup and command timing spans as versioned JSONL; see [Timing traces](TRACE.md) |
