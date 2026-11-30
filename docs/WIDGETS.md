# line editor widgets & terminal ui reference

this document specifies fshell's interactive line editor widgets, terminal user interface (FTUI) components, keybindings, and Vi editing modes.

---

## table of contents

- [overview](#overview)
- [line editor widgets](#line-editor-widgets)
  - [navigation](#navigation)
  - [history search & traversal](#history-search--traversal)
  - [completion & menu navigation](#completion--menu-navigation)
  - [killing, deletion & clipboard](#killing-deletion--clipboard)
  - [text transformations](#text-transformations)
  - [execution, multiline & external editor](#execution-multiline--external-editor)
  - [fzf integration](#fzf-integration)
- [vi mode keybindings & motions](#vi-mode-keybindings--motions)
- [interactive ftui components](#interactive-ftui-components)
  - [sqlite history explorer (`Alt+H`)](#sqlite-history-explorer-alth)
  - [live line analysis](#live-line-analysis)
  - [table inspector (`explore`, `@inspect`)](#table-inspector-explore-inspect)
  - [fuzzy search & picker (`Ctrl+R`)](#fuzzy-search--picker-ctrlr)
  - [inline status panel](#inline-status-panel)
  - [clicking the prompt](#clicking-the-prompt)
  - [interactive config tui (`config tui`)](#interactive-config-tui-config-tui)
- [custom keybinding configuration (`bind`)](#custom-keybinding-configuration-bind)

---

## overview

fshell provides a custom, transactional terminal line editor engine (`crates/fshell-repl/src/ftui/`) built on `ratatui` and the shell's own terminal layer (`fshell-terminal`).

key features:
- **transactional buffer**: multiline text buffer with syntax highlighting, visual selection, and bracket matching.
- **live line analysis**: words coloured by the role the parser gave them and problems underlined before the line runs (see [live line analysis](#live-line-analysis)).
- **dual keymaps**: first-class Emacs and Vi modal keymaps.
- **embedded sqlite explorer**: search and filter historic commands by directory, exit code, and time duration.
- **interactive widgets**: interactive completion grids, fuzzy pickers, status bars, and configuration TUI.

---

## line editor widgets

widgets are named actions dispatched by key chords or macros (`bind <key> <widget>`).

### navigation

| widget name | emacs / default chord | vi normal mode | description |
|---|---|---|---|
| `beginning-of-line` | <kbd>Ctrl+A</kbd>, <kbd>Home</kbd> | `0` | move cursor to start of current line |
| `end-of-line` | <kbd>Ctrl+E</kbd>, <kbd>End</kbd> | `$` | move cursor to end of current line |
| `forward-char` | <kbd>Right</kbd>, <kbd>Ctrl+F</kbd> | `l` | move cursor one character forward |
| `backward-char` | <kbd>Left</kbd>, <kbd>Ctrl+B</kbd> | `h` | move cursor one character backward |
| `forward-word` | <kbd>Alt+F</kbd>, <kbd>Ctrl+Right</kbd> | `w` | move cursor one word forward |
| `backward-word` | <kbd>Alt+B</kbd>, <kbd>Ctrl+Left</kbd> | `b` | move cursor one word backward |
| `beginning-of-buffer` | <kbd>Alt+Home</kbd> | — | move cursor to start of multi-line buffer |
| `end-of-buffer` | <kbd>Alt+End</kbd> | — | move cursor to end of multi-line buffer |

### history search & traversal

| widget name | default chord | description |
|---|---|---|
| `history-search-backward` | <kbd>Up</kbd> | move up in multiline buffer or search previous history matching current prefix; a recalled entry puts the cursor on its first line, so the next press steps further back |
| `history-search-forward` | <kbd>Down</kbd> | move down in multiline buffer or search next history matching current prefix |
| `interactive-history-search` | <kbd>Ctrl+R</kbd> | open interactive fuzzy history search popup |
| `history-explorer` | <kbd>Alt+H</kbd> | launch full-screen SQLite history explorer |
| `aborted-history-search` | <kbd>Alt+R</kbd> | recall and restore aborted commands from the current session |

`up-line-or-history`, `down-line-or-history`, `previous-line` and `next-line` are aliases of the two history-search widgets.

### completion & menu navigation

completion knows what flows through the pipeline. at a field position of a stage that names one (`filter`, `map`, `sort`), it offers the fields the producing builtin declares in its contract, so `ls | filter <kbd>Tab</kbd>` lists `name`, `size`, `type` and the rest, and `git status | filter <kbd>Tab</kbd>` lists the status fields rather than the branch fields. a producer declares its fields next to the builtin that emits them (`crates/fshell-builtins/src/schema.rs`), each with the kind of value it holds, so a new query builtin needs no change in the completer. a respected prefix narrows the list (`ls | map si<kbd>Tab</kbd>` completes to `size`), and a stage that names no field offers nothing but the command's own options: one that takes a pattern, a number or an edge (`grep`, `mark`, `limit`, `count`, `traverse`), or any other command or boundary format, is followed by its arguments rather than a command position. a stage keyword followed by a `-flag` is a command call rather than the stage, as it is to the parser (`sort -r`, `map -x`), so it too offers nothing but that command's options.

when a command word followed by a space names a builtin with a specification, and no history or path suggestion is showing, the line editor shows that command's signature after the typed line, dimmed and separated by `·`: the flags and operands its specification declares (`ls` shows `[OPTION]... [DIRECTORY]...`, `printf` shows `FORMAT [ARGUMENT]...`), then `records` when the command answers with queryable records and `text` when its output is text. the hint appears only at the end of the line, only while the line is still one simple command (no `|`, `;` or `&`), and not while a completion menu is open; it is truncated at the terminal width. it is display only — <kbd>Tab</kbd>, <kbd>Right</kbd> and <kbd>Enter</kbd> act on what was typed, never on the signature.

| widget name | default chord | description |
|---|---|---|
| `expand-or-complete` | <kbd>Tab</kbd> | trigger context-aware completion or advance to next item in menu |
| `reverse-menu-complete` | <kbd>Shift+Tab</kbd> / <kbd>BackTab</kbd> | cycle backward through completion menu |

<kbd>Esc</kbd> dismisses an open completion menu and leaves the line as typed; it is the menu's own key, not a widget chord.

### killing, deletion & clipboard

| widget name | default chord | vi normal mode | description |
|---|---|---|---|
| `delete-char` | <kbd>Delete</kbd> | `x` | delete character under cursor |
| `backward-delete-char` | <kbd>Backspace</kbd> | — | delete character before cursor |
| `delete-char-or-list` | <kbd>Ctrl+D</kbd> (editor key) | — | delete character forward, or exit when the line is empty |
| `kill-line` | <kbd>Ctrl+K</kbd> | — | delete from cursor to end of line, copying to kill-ring |
| `backward-kill-line` | <kbd>Ctrl+U</kbd> | — | delete from cursor to start of line, copying to kill-ring |
| `kill-word` | <kbd>Alt+D</kbd> | — | delete word forward, copying to kill-ring |
| `backward-kill-word` | <kbd>Ctrl+W</kbd> | — | delete word backward, copying to kill-ring |
| `kill-buffer` | — | — | delete entire buffer content |
| `yank` | <kbd>Ctrl+Y</kbd> | — | paste text from kill-ring / system clipboard |

the editor itself runs `delete-char-or-list` on <kbd>Ctrl+D</kbd> before the keymap: it leaves the shell on an empty line (twice when `ignoreeof` is set) and deletes forward otherwise, so that key is not one `bind` can move. `interrupt` is an alias of `abort`.

### text transformations

| widget name | default chord | description |
|---|---|---|
| `capitalize-word` | — | capitalize next word and advance cursor |
| `upcase-word` | — | convert next word to uppercase and advance cursor |
| `downcase-word` | — | convert next word to lowercase and advance cursor |
| `transpose-chars` | — | swap adjacent characters |
| `transpose-words` | — | swap adjacent words |
| `apply-fix` | <kbd>Alt+A</kbd> | apply the fix the problem under the input offers (see [live line analysis](#live-line-analysis)) |
| `undo` | <kbd>Ctrl+Z</kbd> | undo last buffer modification (vi: `u`) |
| `redo` | — (vi: <kbd>Ctrl+R</kbd>) | redo last undone modification |

the five word transformations have no default chord: fzf keeps <kbd>Ctrl+T</kbd> and <kbd>Alt+C</kbd>, the chords readline gives `transpose-chars` and `capitalize-word`. they stay implemented, and any of them can be bound (`bind --force ctrl-t transpose-chars`).

### execution, multiline & external editor

| widget name | default chord | description |
|---|---|---|
| `accept-line` | <kbd>Enter</kbd> | validate syntax; continue while incomplete, otherwise execute |
| `newline-and-indent` | <kbd>Shift+Enter</kbd>, <kbd>Ctrl+Enter</kbd> | insert newline with auto-indentation |
| `abort` / `interrupt` | <kbd>Ctrl+C</kbd> | cancel current edit buffer or terminate foreground job |
| `clear-screen` | <kbd>Ctrl+L</kbd> | clear terminal screen and redraw prompt |
| `edit-command-line` | <kbd>Alt+E</kbd> | open the current buffer in `$VISUAL`, then `$EDITOR`, then nano |
| `toggle-help` | <kbd>F1</kbd> | display context-sensitive help popup for current command |

### fzf integration

| widget name | default chord | description |
|---|---|---|
| `fzf-file-widget` | <kbd>Ctrl+T</kbd> | fuzzy select files and insert them into the command line |
| `fzf-cd-widget` | <kbd>Alt+C</kbd> | fuzzy select a directory and change to it |

a buffer that ends inside a construct continues on <kbd>Enter</kbd>: heredocs,
quoted strings, open braces/parens/brackets and POSIX blocks all keep the editor
open, and the footer names what is pending (`heredoc`, `quoted string`, `open
brace`, `posix shell`, …). <kbd>Alt+Enter</kbd> also inserts a soft newline on
terminals that report the modifier. <kbd>Ctrl+J</kbd> is a line feed and submits
the buffer, exactly as it does in bash and zsh.

pasted text is inserted verbatim and never executed: bracketed paste keeps a
multi-line script in one buffer, a trailing newline does not run it, and the
script executes only when you press <kbd>Enter</kbd>. A heredoc, a block or a
POSIX loop pasted as a script runs as one submission, and history recalls the
whole entry. CRLF clipboard line endings are normalized to LF.

---

## vi mode keybindings & motions

switch between editing modes:

```fsh
config set keybinding vi       # switch to Vi modal editing
config set keybinding emacs    # switch to Emacs modeless editing (default)
config set --save keybinding vi  # and keep Vi for later shells
```

vi mode is a core subset: the normal-mode and insert-mode keys below. there are no operators (`d`, `c`, `y` followed by a motion), no counts, no registers, no text objects and no visual mode; `bind --mode vicmd` and the other vi widgets can still be bound to a chord of your own.

### mode transitions

- **to Normal mode**: press <kbd>Esc</kbd> (a terminal sends <kbd>Ctrl+[</kbd> as that same key)
- **to Insert mode**: `i` (insert before the cursor) or `a` (append after it)

### normal mode

| key | does |
|---|---|
| `h` / `l` | move one character left / right |
| `j` / `k` | next / previous history entry |
| `w` / `b` | move one word forward / backward |
| `0` / `$` | start / end of the line |
| `x` | delete the character under the cursor |
| `u` | undo |
| <kbd>Ctrl+R</kbd> | redo |
| <kbd>Enter</kbd> | accept the line |

### insert mode

| key | does |
|---|---|
| <kbd>Esc</kbd> | back to normal mode |
| <kbd>Ctrl+A</kbd> / <kbd>Ctrl+E</kbd> | start / end of the line |
| <kbd>Ctrl+W</kbd> / <kbd>Ctrl+U</kbd> | delete the word / line before the cursor |
| <kbd>Ctrl+R</kbd> | interactive history search |
| <kbd>Tab</kbd> | expand or complete |
| <kbd>Enter</kbd> | accept the line |

---

## interactive ftui components

### sqlite history explorer (`Alt+H`)

an interactive full-screen TUI for analyzing command history, opened by <kbd>Alt+H</kbd> at the prompt or by `history` alone:

```
┌─ History Explorer ─────────────────────────────────────────────────────────────┐
│/ git                                       Filter: GLOBAL                     │
├──────────────────────────────────────────────┬─────────────────────────────────┤
│ Commands (200+)                          ┃   │ Execution Context               │
│❯ ✔ git commit -am "docs: update"     42ms    │ Command      git status         │
│  ✘ cargo test -p fshell-engine      890ms    │ Exit         failure (2)        │
│  ✔ git status                         18ms   │ Executed     2026-08-24 16:15:22│
│  ? git push                              —   │ Directory    ~/dev/fshell       │
│                                              │ Host         me @ laptop        │
└──────────────────────────────────────────────┴─────────────────────────────────┘
```

- **search**: type in the search bar to filter; <kbd>Ctrl+R</kbd> cycles the filter between global, host, directory and session scope. what you type is a query, never a command.
- **panes**: <kbd>Tab</kbd> / <kbd>Shift+Tab</kbd> move focus between search, list and preview; the footer only lists the keys the focused pane answers to.
- **scrolling**: the wheel scrolls the pane it points at, a click selects a row, <kbd>j</kbd>/<kbd>k</kbd> (or the arrows) move the selection, <kbd>PageUp</kbd>/<kbd>PageDown</kbd> move a screenful, <kbd>g</kbd>/<kbd>G</kbd> jump to the newest or oldest loaded row. the window always follows the selection.
- **paging**: the ledger is read a page at a time, so the title reads `Commands (200+)` when older rows are still on disk; reaching the end of the loaded rows asks for the next page.
- **results**: a command whose result this session kept shows it in the preview: its `out` number, how many items it holds, its fields and its first items.
- **actions**: <kbd>Enter</kbd> runs the selected command, <kbd>e</kbd> (or <kbd>Ctrl+E</kbd>) opens it in the editor, <kbd>Esc</kbd> / <kbd>Ctrl+C</kbd> leaves without running anything.

### live line analysis

while you type, the line is parsed by the engine that would run it, so what the editor shows is what pressing <kbd>Enter</kbd> would do:

- **words are coloured by their role in the parse**: a reserved word, a native record stage (`filter`, `map`, `sort size`), or a command. `sort size` is a stage and `sort -n` a command; `if` is a keyword at the start of a command and a plain word as an argument. a command name is coloured by what it resolves to: a function, an alias or builtin, an executable, or nothing (`unknown_command`).
- **problems are underlined before the line runs**: a syntax error, or a pipeline naming a field none of its records carry (`ls | sort nmae`). the row under the input says what is wrong and, when the shell knows one, the fix (`did you mean `name`?`).
- **a fix is one key away**: when the fix rewrites only the line as typed and needs no judgement, the row names the key that applies it, <kbd>Alt+A</kbd> by default (`apply-fix`), which rewrites the line and leaves the cursor after the change. a line that failed after <kbd>Enter</kbd> comes back on the next prompt with such a fix already applied.
- **a problem the typed word could still become waits**: while the cursor is at the end of the line, a problem stays quiet when the word it marks is the start of the correction the problem suggests, so `sort nam` on the way to `sort name` waits until the word is left. a finished word no correction extends (`ls | map name | sort size`) is reported at once, and a syntax error waits wherever it points, as `for i in 1 2; d` is on its way to `do`.

a POSIX line (`for i in 1 2; do echo $i; done`) is read by the POSIX parser, so it is not reported as a native syntax error.

### table inspector (`explore`, `@inspect`)

`ls | explore` (or `inspect`, or `… | @inspect`) opens the records in a full-screen table; it is a record browser, so a byte stream, which carries no records, passes through `explore` unchanged rather than opening. narrowing and ordering it builds the pipeline that would show the same table, written under the table as you go:

| key | does | adds |
|---|---|---|
| <kbd>h</kbd>/<kbd>l</kbd>, <kbd>j</kbd>/<kbd>k</kbd> | move between columns and rows | |
| <kbd>s</kbd> | sort by the column; again to reverse | `sort size`, `sort size desc` |
| <kbd>/</kbd> | keep the rows whose column contains the text typed, ignoring case | `filter name ~ "(?i)text"` |
| <kbd>=</kbd> | keep the rows whose column equals the selected cell | `filter type == "dir"` |
| <kbd>x</kbd> | leave the column out | `map name size` |
| <kbd>u</kbd> | take back the last step | |
| <kbd>p</kbd> | leave, and open the next prompt with the command line that runs the pipeline | |
| <kbd>Enter</kbd> | show the selected record | |
| <kbd>e</kbd> | write the rows shown to a new JSON file in the temporary directory | |
| <kbd>q</kbd> / <kbd>Esc</kbd> | leave | |

the table applies each step with the same comparison and matching the pipeline uses, so `p` turns `ls | explore` into, say, `ls | filter type == "dir" | sort size desc`, which prints the rows the table showed. filters come first in the order taken, then the last sort, then the kept columns. a step whose text would not read back as the same stage (a column whose name is not a bare word, a value with no literal such as a date) is refused with a note in the footer. the inspector opens in `-c` and in scripts too, but only an interactive session has a next prompt: there, and for `@inspect`, which does not know which command line it is in, it offers no <kbd>p</kbd>.

### fuzzy search & picker (`Ctrl+R`)

in-line fuzzy picker over history with real-time substring highlighting and instant buffer insertion.

### inline status panel

displays real-time system and session telemetry below the prompt and any active output, completion, or history panel (enabled via `setopt status_bar` or `$FSH_STATUS_BAR=1`):

```text
 ~/dev/fshell [main*] ── venv:(fsh-dev) ── jobs:0 ── 2026-08-24 16:20 ── [sess:default]
```

### clicking the prompt

in a terminal that reports clicks on a marked prompt (kitty, Ghostty, and terminals built on Ghostty such as cmux), a left click on the prompt:

- in the command line moves the cursor to the character clicked, on any line of a multi-line command; a click on the prompt or the line-number gutter moves it to the start of that row's text;
- on a completion menu entry inserts that entry, as <kbd>Enter</kbd> does;
- on an entry of the fuzzy history picker puts that command on the line, as <kbd>Enter</kbd> does.

the prompt never turns on mouse reporting, so dragging still selects text, the wheel still scrolls back, and clicks outside the prompt reach the terminal as they always did. instead fshell marks the prompt with `OSC 133;A;click_events=1`, and the terminal sends it a plain left click inside the prompt; fshell reads back where the prompt is with one cursor-position query per click. it also marks where a command's output starts (`OSC 133;C`) and where it ends with its exit status (`OSC 133;D`), which these terminals use to jump between prompts and to select a command's output. a terminal that does not know the marks ignores them and clicks there change nothing; tmux does not pass the click reports on. full-screen interfaces such as the history explorer turn on mouse reporting within their own screens.

### interactive config tui (`config tui`)

built-in Ratatui interface for inspecting and changing the shell's options, theme, aliases, hooks, environment variables and prompt:

```fsh
config tui
```

a change applies to the session at once, with documentation for each option; saving (or answering yes when leaving with unsaved changes) writes the changed entries to `settings.toml`. `errexit`, `noexec`, `xtrace` and `verbose` apply to the session only and are not saved.

---

## custom keybinding configuration (`bind`)

configure keybindings in `~/.config/fsh/init.fsh`:

```fsh
# bind key chord to widget
bind "ctrl-x" "history-explorer"

# take a chord from the widget that holds it
bind --force "ctrl-t" "transpose-chars"

# bind key to text typed as if by hand
bind --macro "ctrl-g" "git status\n"

# list the active keymap's bindings, and every widget with its chords
bind
bind --widgets
```

a chord that already runs another widget is refused, and the diagnostic names what holds it; `bind --force` replaces that binding. `bind --widgets` prints one record per widget with the chords the registry actually holds, so a widget with no default chord shows an empty column and a chord shown there is one that runs.
