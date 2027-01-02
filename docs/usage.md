# 🔧 Usage

[← README](../README.md)

### Basic Usage

```bash
# Start the shell interactively
dogesh

# Execute a single command
dogesh -c "echo 'Hello, World!'"

# Execute an inline Lisp program
dogesh -l "(print \"Hello from Lisp!\")"

# Execute a Lisp script file
dogesh lisp ./script.lisp
dogesh lisp ./script.lisp -- first second
```

Both inline (`-l`) and file (`dogesh lisp FILE`) modes evaluate every
top-level form in order as one program. Inside a program, `*argv0*` is the
script path (`"dogesh"` for `-l`) and `*argv*` is the list of remaining
arguments — `(length *argv*)` gives the argument count, and option-looking
arguments are kept verbatim (use `--` to separate them from the file path).
The file path resolves against the current working directory, `config.lisp`
loads before the program as usual, and the final value prints unless it is
NIL. A successful evaluation exits 0; read, parse, or runtime failures exit
non-zero with the script path in the diagnostic.

At the normal dogesh prompt, enter a single parenthesized Lisp expression
directly. For example, `(+ 20 22)` prints `42`. The expression runs in the
current shell, so `(define price 120)` followed by `(* price 3)` prints `360`.

Press Tab while typing a Lisp name at either the normal prompt or `lisp>`.
For example, after defining `price`, type `(* pric` and press Tab to complete
`price`. At the start of a list, Tab suggests functions, macros and special
forms such as `defun`. In arguments it also finds variables from the current
Lisp environment. A unique match is inserted immediately. For multiple
matches, choose one from the completion list. Strings and `;;` comments are
left alone. On a blank line at `lisp>` or `....>`, Tab indents by two spaces.

Tab also finds local names in unfinished expressions, including across lines.
In `(defun total (item-price) (let ((tax-rate 2)) (+ item-pr`, pressing Tab
completes `item-price`. Type a space and `tax-r`, then press Tab for `tax-rate`.
Each `let` binding is available to later initializers and the body. Function
parameters are available in the body. Completion reads the draft without
running it, and local names disappear when their scope closes.

When the whole input parses as one Lisp form, Lisp takes precedence over
shell grouping. For example, `(echo hello)` calls the Lisp function `echo`.
Append a semicolon to run a shell group instead, as in `(echo hello);`.
Scripts, piped input and `dogesh -c` keep their usual shell syntax.
Notebooks and `blocks export` replay direct expressions with `dogesh -l`.
Each step starts a fresh process, so definitions from earlier steps are
unavailable during playback.

Type `lisp` on its own to try several expressions in the
current shell. You can use definitions from `config.lisp` and keep using
new definitions after you return to the shell.

```text
dogesh> lisp
lisp> (define price 120)
120
lisp> (* price
....>    3)
360
lisp> :quit
dogesh> lisp '(print price)'
120
```

Each submission prints its last value unless it is NIL. An unfinished list
or string opens the `....> ` prompt. Press Ctrl-C to discard the whole input.
After a syntax or evaluation error you can enter another expression.
Use `:quit` at `lisp>` or Ctrl-D on an empty line to return to the shell.
The editor runs in the foreground with stdin and stdout connected directly
to the terminal. In a shell script, pass a quoted expression to `lisp` and
use `print` for output.

> **Renamed from `dsh`:** the binary is now `dogesh`, the config directory is
> `~/.config/dogesh`, project skills live in `<project>/.dogesh/skills`, and
> `DSH_*` environment variables are now `DOGESH_*` (old names are not read).
> Migrating from an older checkout:
> `mv ~/.config/dsh ~/.config/dogesh`, rename each project's `.dsh` to
> `.dogesh`, and replace `DSH_` with `DOGESH_` in your hook scripts and settings.

At the prompt, bracketed paste lets you edit multiple lines before running
them. The prompt reports the previous command's status and duration, and
finished jobs appear above the input line. Send a job to the background
with `&` and manage it with `jobs`, `fg` and `bg`.

Use `|` for text pipelines or [`|:` for structured data](structured-pipelines.md).
The shell also supports redirection, command substitution, process
substitution (`<(...)` and `>(...)`) and integer arithmetic in `$((...))`.

Brace lists expand from left to right. For example, `log-{a,"b,c"}.txt`
produces `log-a.txt` and `log-b,c.txt`. Each choice splits into arguments
independently. With `items='red blue'`, `{green,$items}` gives three arguments
and `{green,"$items"}` gives two. An empty choice in `{a,}` adds no argument,
while `{a,""}` passes an empty second argument. The shell evaluates each
command substitution once and reuses its output across choices.
Wildcard matches sort by the full pathname within each choice.
An unmatched `{` stays literal and leaves later lists active. A redirect
such as `> log-{a,b}.txt` fails before opening either file. To use the
literal filename, write `> 'log-{a,b}.txt'`.

### Finding and running commands

Use `command -v NAME` for a quiet presence check. It prints the first
match as an alias definition, a builtin or exported Lisp name, or a path.
An unknown name sets status 1. With multiple names any missing name sets
status 1. Use `type NAME` or `command -V NAME` for a description and
`type -a NAME` to list matches in lookup order, including other executables
on PATH. If a program earlier on PATH becomes executable, lookup and
execution pick it up without requiring a new PATH assignment.
Queries use the current shell's state. An isolated helper does
not load the parent session's Lisp functions.

`command NAME [ARG...]` skips aliases, exported Lisp functions and automatic
directory changes. Builtins retain precedence over external executables.
Use an explicit pathname to bypass a builtin too. Use `command -- NAME`
if the name starts with a dash.

### Checking input

- `dogesh --no-config -c 'command -v git'` skips startup config.lisp and
  MCP configuration. It still inherits environment variables.
- `dogesh --check -c 'echo ok && pwd'`, `dogesh --check FILE` and
  `dogesh --check < FILE` check shell syntax without loading configuration,
  starting commands, expanding substitutions or opening redirect targets.
  Place flags before `-c`. Status 0 means accepted syntax, 1 indicates
  an input read error and 2 indicates invalid syntax or arguments.
- Diagnostics use one-based line and column numbers. The checker examines
  skipped branches too. It cannot predict alias rewrites, dynamic arguments,
  command availability or runtime failures.
- See `help syntax` and `help compatibility` at the prompt.

When you paste into the editor, a `Paste:` notice above the prompt flags
recognized compatibility issues such as Bash arrays, `[[ ... ]]`, here-documents
and unsupported `set` options. It checks the whole draft, including earlier
continuation lines, and suggests an alternative before you press Enter. A leading
`!` or `!&` gets a chat or background AI task reminder. Pasting leaves the text
editable and never runs it or sends it to chat. Syntax hints skip incomplete
drafts, interactive AI output pipes (`|!`) and drafts larger than 64 KiB.
Silence does not guarantee valid syntax.

### Batch input and compatibility

- Unquoted `NAME=(...)` and `NAME+=(...)` assignments, including operands
  of `export`, `declare`, `typeset`, `local` and `readonly`, and `[[`
  in command position stop the input before execution. The check also
  covers indexed assignments such as `items[0]=value`, adjacent text and
  conditions after pipeline prefixes such as `time -p`. For command
  output use `name=$(printf doge)`. For simple conditions use `test -d .`
  or `[ -d . ]`. Run scripts that require arrays or `[[ ... ]]` with Bash.
- A standalone `(list)` runs in an isolated shell and writes directly to
  stdout. Its exit status controls `&&` and `||`. Use `$(...)` to substitute
  output. Group arguments, outer redirects and pipelines are unsupported.
- Here-documents and here-strings are unsupported. An unquoted `<<` operator
  stops script input before any following lines can run as commands.
- In `-c` and piped input, unsupported `set` options such as `-e` and `-u`
  stop the batch. Use `set -o pipefail` for pipeline status. Ordinary
  command failures still allow subsequent commands.
- Leading `!` introduces chat, not logical negation. At the prompt this
  works directly. For noninteractive chat explicitly opt in with
  `dogesh --allow-chat -c '! explain pipes'` or `dogesh --allow-chat` when
  piping input. Configured chat may send prompts to your provider.
  Background `!&` still requires an interactive terminal.
- Shell negation such as `true && ! false` or `echo $(! false)` is rejected
  before execution. Use `command_name || handle_failure` to handle a failed
  command. A literal `!` in an argument, such as `test ! -e file`, still works.

### Removing variables and aliases

`unset [-v] [--] NAME...` removes each shell variable and its export
attribute. Missing names succeed. Invalid names and unsupported options
such as `-f` return a nonzero status. Assigning the variable again keeps
it local until you export it.

Use `unalias [--] NAME...` to remove individual aliases or `unalias -a`
to remove all aliases. A missing name returns a nonzero status and the
other names are still removed. The change applies to subsequently parsed
input. Aliases defined in config.lisp can return on reload.

### Column completion after `|:`

Press Tab in the first or a later stage to complete a `where` left operand, a `sort` column
(including a leading minus for descending order), or any `select` column.
For example, `ps aux |: where cp` completes to `cpu`, and both
`ls -l |: sort -si` and `ls -l |: select name si` complete the name `size`.
After a filter, `ps aux |: where cpu > 5 | sort -cp` completes to `-cpu`.
After `select`, only the selected columns remain available.
The chooser shows types as hints. Esc leaves the input unchanged.

Tab uses text columns from the output schemas loaded at shell startup. It
matches a single literal command and its arguments, so `ps -ef` has different
columns from `ps aux`. It does not run the command. Aliases, ambiguous producers,
preferred JSON output, quoted columns, Lisp expressions, right operands and
unsupported transformations get no column suggestions. Unknown schemas such as `echo |: select`
do not fall back to file completion.

### Smart Pipe

Use `|` at the start of a command to pipe the output of the immediately preceding command.

```bash
# First command
echo "Hello, World!"

# Pipe the output to the next command
| tr '[:upper:]' '[:lower:]'
# Output: hello, world!
```

This works with any command (external or built-in) as the shell automatically captures the standard output.

### Command Output History

Use `out` for direct access to captured output and `tm` for interactive fuzzy search with preview.

```bash
# Show the most recent captured stdout
out

# List captured outputs with previews
out --list --limit 25

# Clear captured output history
out --clear
```

### Command Blocks

Every foreground interactive command is recorded as a session-local command block, including commands that produce no output. Blocks keep command text, cwd, exit code, duration, captured output references, and optional `ai-watch` summaries.

```bash
# List recent blocks
blocks

# Inspect a failed command
blocks list --failed
blocks show 1 --stderr
blocks diff 4 1 --stderr
blocks diff @23 @29 --tail
blocks diff --previous
blocks diff --previous 3 --stdout
blocks diff --last-success
blocks diff --last-success @29 --tail

# Reuse or explain a block
blocks command 1
blocks fix 1             # deterministic, inserts/runs nothing
blocks fix 1 --ai        # explicit AI fallback
blocks explain 1

# Machine-readable session or opt-in persistent metadata
blocks list --json
blocks --scope persistent --json

# Browse them full-screen (same as Ctrl+O)
blocks tui

# Export blocks as an executable Markdown runbook
blocks export --range 1..5 -o runbook.md
blocks export --ids 3,7 --title "Deploy" --ai   # AI adds one-line step notes
notebook-play runbook.md                        # replay it step by step
```

#### Comparing runs

`blocks diff A B` compares saved session output without rerunning either command.
Use unfiltered `blocks list` positions (1 is newest) or fixed session IDs like
`@23`. Positions shift on each command. IDs only work while the block is retained.
The headers show IDs, timestamps, exit codes and durations.
Lines marked `-` come from A and `+` from B. Choose one of `--stdout`,
`--stderr`, or `--all` (default, separate streams). A successful comparison exits 0
even when lines differ. Display lines normalize terminal escapes and overwrites,
so matching lines do not imply identical bytes.

`blocks diff --previous [A]` uses A (default 1) as the **newer** block.
It searches older blocks in this session for the first exact match of the
full command (including spaces and quotes) and known working directory.
For example, with `cargo test` in `/a`, `/b`, and `/a` at indices 1, 2, and 3,
`--previous` compares 3 to 1, just like `blocks diff 3 1`. The older block
appears first with `-` lines. The same stream options apply. A failed run
or partial capture still counts. `--last-success [A]` uses the same rules
but skips older nonzero exits. Both searches accept a position or `@ID` for A.
They match command text and directory even if the branch or environment changed.
An invalid index, unknown base directory,
or no retained match writes an error to stderr and exits nonzero.

An empty stream may be empty or uncaptured. A PTY can merge stderr into stdout.
Treat changes as partial when data is missing or truncated. Each stream compares
up to 64 KiB and 400 display lines per block and shows up to 100 changed lines
and 16 KiB. If the changes exceed the byte limit, long lines are shortened
with `…` to leave room for later changes. Command headings are shortened
after 512 bytes. Add `--tail` to compare the last 64 KiB and last 400 display
lines per stream instead of the beginning. When the report itself is limited,
`--tail` keeps the final changes. Only retained output is available.

#### Runbooks

`blocks export` turns recorded blocks into a Markdown runbook: each command is
a ```` ```sh ```` block, output excerpts are quoted (never re-executed), and
metadata such as exit codes rides in HTML comments. The result plays back with
`notebook-play`, which confirms each step before running it — record a
procedure once, then replay or share it.

Each confirmed block runs as one script. Bash blocks use `bash`. Blocks tagged
`sh` and untagged code blocks use `/bin/sh`. A failed block stops playback
and returns its exit status. End-of-input at a prompt stops playback. Each
block starts in the displayed playback directory with a fresh shell. Keep
commands that share variables or shell options in the same block. Start an
exported runbook from the equivalent of its first recorded directory. New
exports include an explicit `cd` for steps recorded in another directory.
Export reports an error if a recorded directory contains the Unicode
replacement character and its original pathname is ambiguous.
For older exports and hand-written notebooks, put the required `cd` in the
same block as the command that needs it.

Runbooks can be parameterized with the same `{{name}}` / `{{name:default}}`
markers snippets use: `notebook-play` prompts for each placeholder once (or
takes `--var name=value` for non-interactive use). Only identifier-shaped
names count as placeholders, so Go-template syntax in recorded commands
(`docker ps --format '{{json .}}'`) replays verbatim. Select blocks by display
index (`--range 1..5`, `--last 3`) or by stable id (`--ids`); steps are always
written oldest-first. `--ai` asks the configured model for a one-line
description per step, and the export still succeeds without them if the
request fails.

#### Block Browser

`Ctrl+O` opens a two-pane browser over this session's blocks: the list on one
side, the selected block's captured output on the other. Escape sequences are
stripped and `\r` progress bars are collapsed to their final state, so a
`cargo build` block reads as a handful of lines rather than thousands. Output
from full-screen programs such as `vim` is almost entirely cursor positioning,
so those blocks start folded.

- `j` / `k` / `↑` / `↓` - move in the list, or scroll when the output pane has focus
- `Tab` - switch pane · `g` / `G` - top / bottom · `Ctrl+D` / `Ctrl+U` - page the output
- `Space` - fold / unfold · `s` - cycle stdout / stderr / both · `W` - toggle wrapping
- `/` - filter by command **or output text** · `f` - failed only · `w` - `ai-watch` blocks only
  Press Enter in the filter to unfold the selected block and jump to its
  first matching output line. `n` / `N` jump to the next / previous matching
  line, wrapping within the selected stream. The first hit on each line is
  highlighted. Matching is literal and case-insensitive. Command-only
  matches stay in the list. Use `s` to change streams or `/` then Esc to clear.
- `p` - preview captured JSON without running the producer. In the combined
  view, this uses stdout, falling back to stderr only when stdout is empty.
  Use ↑/↓ to choose a column and Space to select columns (none means all).
  Type `/` then a substring to filter on the current column, even if it is
  hidden from the projection. Enter applies the filter, Esc cancels editing,
  ←/→ step through results, Home/End jump to the first/last, `c` resets the
  view and Esc returns to the browser. For example, select `id` and filter
  `status` by `failed` to see just the IDs of failed jobs.
  Supports one object, an array of objects or JSON Lines up to 256 KiB,
  4,096 rows and 128 top-level columns. Top-level keys must be unique per
  row. Nested objects and arrays are placeholders. Matching uses the full
  scalar value, ignoring case. The preview shortens cells after 256 characters.
- `c` / `y` - copy the command / the output
- `Enter` - replace the whole draft with the selected command · `r` - run that command, including from a continuation prompt · `d` - `cd` to where it ran
- `e` - explain it with AI · `?` - key help · `q` / `Esc` - close
- `m` - mark for export · `x` - export marked (or selected) blocks as a runbook
- `t` - from Ctrl+O, inspect Rust failures. After `cargo test -p PACKAGE --lib`,
  select a failed test with ↑/↓ and press Enter to put its `--exact` command
  into the editor. Press Enter again to run it. Esc goes back. The list, test
  outcomes, summary and Cargo rerun hint must agree. `blocks fix @ID --json`
  also lists the individual reruns. Alt+F keeps its single-test behavior.
- `t` also lists individual pytest failures. Run e.g. `pytest -q tests`,
  then use Ctrl+O, `t`, ↑/↓ and Enter to **draft** a command for one test.
  Check the quoted node ID before pressing Enter again to execute it.
  The picker reads the selected block's short summary, independently of
  pytest's current last-failed cache. It accepts simple `pytest`,
  `python -m pytest`, `python3 -m pytest` and `uv run pytest` invocations
  with common display flags, optional `-x` and at most one local relative path.
  It requires exit 1, a complete summary in one stream, matching failure
  counts and local Python files in the original directory. Complex parameter
  IDs, mixed errors, unsupported flags and more than 512 failures leave the
  original output visible. This picker does not change Alt+F or `blocks fix`.
- `o` inside the Rust failure list opens the selected panic location or compiler
  diagnostic in `VISUAL` / `EDITOR`. Compiler locations require a simple
  `cargo test`, `check`, `build` or `clippy` command and an error with a local
  `--> file.rs:line:column`. Compound commands and alternate manifests are
  excluded because they can change the base directory of relative paths. Only
  existing Rust files within the original, current directory are opened.
  Vim, Neovim, Nano, Emacs and VS Code get position arguments. Unknown editors
  get the filename. Incomplete or inconsistent logs, a different directory
  or a changed Git worktree
  leave the saved output visible with an explanation.
- `b` - compare the selected block with its last success, including successes
  hidden by filters. Recorded Git worktree identities must also match.
  Use `t` to switch between the beginning and end, arrows
  to scroll and Esc to return. The draft stays intact.
- `h` inside a failed block's last-success comparison opens a local report.
  It starts with the two UTC timestamps, exit codes and added/removed display
  line counts for the selected head or tail. Partial capture is marked.
  Press `c` to add the command or `x` to pick a changed line with ↑/↓ and
  Enter. Removed lines go to the expected result and added lines to the
  actual result. Tab selects one of four sections. Use `e` to edit, ←/→ to
  move, Ctrl+U to clear the section and Enter to finish editing.
  Lines covered by detected secrets are masked before selection, including
  values split across lines. Use `m` to mask common secrets and path tokens. Review the preview with ↑/↓
  and edit missed values, especially paths containing spaces. Press `y` twice
  to copy plain text to the system clipboard (OSC 52 fallback). Esc backs
  out. Nothing is posted, executed or sent to AI. A separate chat can still
  retrieve other history through the shell history tool.
- `v` - from Ctrl+O, insert one captured value into the current draft.
  For example, after running `docker ps`, type `docker logs ` with a trailing
  space, press Ctrl+O, select the block, press `v`, and type part of an ID.
  Use ↑/↓ to select, Enter to insert the previewed argument, or Esc to go
  back. A leading `-` requires an extra `y` because it may act as an option.
  The command stays in the editor until you submit it.

Place the cursor in an empty argument position outside quotes, after a literal
command name. Command positions (including after `command --` or `nopty`),
redirect targets, AI prompts, `ai-watch` and drafts using command aliases are
excluded. The picker
uses the selected streams and offers plain lines, whitespace-separated words
and fields of JSON objects, arrays and JSON Lines. It skips marked incomplete
streams and values with unsafe control characters. It shows up to 4,096
candidates with a 1,024-byte limit per value. JSON streams must fit in
256 KiB, with unique keys of at most 100 bytes, no control characters in
keys and field paths up to 160 bytes. No command is rerun to discover values.

Copying uses the system clipboard, falling back to OSC 52 so it still works over
SSH. Blocks remain session-local by default. `blocks --scope persistent` reads
the opt-in command ledger described below; it contains metadata only unless
output storage was explicitly enabled. Filters such as `--failed` are applied
to the complete persistent ledger before `--limit` selects the newest results.

### Machine-readable output

`task --json`, `pm status --json`, `doctor --json`, `history --json`,
`blocks list --json`, `timing --json`, and `cron list`/`cron status`/`cron history`
(each with `--json`) write exactly one JSON value to
stdout. JSON mode and non-TTY output omit ANSI decoration and interactive
prompts; diagnostics go to stderr and failures return a non-zero status. Field
names use `snake_case`, and optional collections are emitted as empty arrays
rather than presentation text.

If `timing.json` is missing, `timing` reports empty statistics. If the file
cannot be read or contains invalid statistics, the report fails. A shell
that starts with such a file suspends automatic timing saves to preserve it.
To recover, repair the file and restart the shell, or use `timing --clear`
to discard the old statistics and resume saving in the current shell.

On Unix, `doctor --json` displays invalid UTF-8 bytes in paths using the
Unicode replacement character. These paths are for display only.

Focused doctor calls keep the same envelope and add section-specific `details`;
for example, `doctor safety --json` reports safety configuration while
`doctor validate --json` reports the selected validation commands.

`doctor config` keeps the config-file and runtime-skills diagnostics and reports
current runtime preferences. In `doctor config --json`, `details.effective`
contains exactly `suggestion_mode` (`off`/`ghost`), `transient_prompt`, `auto_pair`,
`status_line`, `failure_hint`, `auto_notify_enabled`, `auto_notify_threshold`
(integer seconds), `command_ledger_mode` (`off`/`metadata`/`output`), and `pipefail`.
The other six values are booleans. These values describe current state, including
changes made after startup; they do not claim which file set a preference.
The full JSON report includes the same config object at `details.config`.
If runtime state is unavailable, `effective` is null with
`effective_error: "runtime-config-unavailable"`.

Run as `blocks tui` there is no input buffer to fill, so `Enter` prints the
command and `r` runs it. From `Ctrl+O` and the command palette, both put it in
the buffer for you to confirm.

Many blocks legitimately have no output: it is only captured for a foreground
external command that is not redirected, not part of a pipeline, and not
PTY-proxied. The browser says so rather than showing an empty pane.

### Status Line

An optional line pinned to the bottom row, showing scheduled tasks,
background jobs, git state and GitHub notifications:

```
⏱ 3 failing 1   ⚙ 2 jobs    main ●4 ↑1   🐙 5
```

**Off by default.** Enable it in `config.lisp`:

```lisp
(pref-status-line t)
```

`DOGESH_STATUS_LINE=0` forces it off regardless, and it stays off on a non-terminal or a
terminal shorter than three rows.

It works by reserving a scroll region (DECSTBM) so the bottom row sits outside the
scrolling area — the prompt, command output and job notices are unaffected. The region
is released whenever something else needs the whole screen (`Ctrl+R`, `Ctrl+O`, `Alt+x`,
tab completion, `$EDITOR`, and any foreground command) and restored afterwards, and it
is always released on exit.

Everything shown is read from caches the shell already maintains, so the status line
never adds work to the prompt. It is off by default because DECSTBM support varies
between terminals.

### Cron Jobs

`cron` runs a shell command on a schedule:

```bash
cron add --name fetch 5m git fetch --all
cron add --name prs --on change '0 9-17 * * mon-fri' gh pr list
cron add --quiet 30s 'df -h /'
cron list                               # id, schedule, state, next run, last result
cron history fetch                      # recent runs
cron logs fetch                         # a run's recorded stdout/stderr (each stream clamped to 8 KiB)
cron rm prs
cron pause                              # stop every job, keeping the definitions
cron resume
```

Unlike the old `sched` builtin it replaced, jobs persist across restarts (a SQLite store
under `$XDG_STATE_HOME/dogesh/cron`, not `config.lisp`) and understand real wall-clock
schedules, not just intervals:

| Form | Example | Meaning |
| --- | --- | --- |
| Interval | `30s` / `5m` / `1h` | Every N seconds/minutes/hours, from the previous run. 5s-24h. |
| Cron expression | `0 9 * * mon-fri` | Five fields (minute hour day-of-month month day-of-week), on the local wall clock. |
| Macro | `@hourly` / `@daily` / `@weekly` / `@monthly` / `@yearly` | Shorthand for a fixed cron expression. |
| `@reboot` | `@reboot` | Once per interactive session runner start; never fires from an external tick. |
| `@manual` | `@manual` | Only an explicit `cron run` / `cron run --now`; never fires on its own. |

**Always quote a cron expression** — `cron add */5 * * * * git fetch` is glob-expanded by
the shell before dogesh ever sees it. `cron add` detects the common shapes of this mistake
and names the fix.

**Two ways a job fires**, and either is enough on its own:

- **A dogesh session is open.** Each interactive session runs its own scan for due jobs and
  starts them — nothing to install, works the moment you `cron add`. Closing every
  session pauses that clock until one opens again, unless:
- **An external tick is installed.** `cron setup` prints a crontab line, a systemd user
  timer, or a launchd agent (auto-detected, or pick with `--crontab`/`--systemd`/`--launchd`)
  that calls `dogesh -c "cron tick"` on a schedule — this is what makes a job fire while
  logged out. `cron setup` only prints; it never installs anything itself.

Whether a run is worth reporting is set by `--on`, same meanings as before:

| `--on`      | Reports                                              |
| ----------- | ---------------------------------------------------- |
| `never`     | Nothing (`--quiet` is a shorthand)                   |
| `failure`   | The command started failing, and again when it recovers |
| `change`    | The output differs from the previous run              |
| `both`      | Either of the above — **default**                    |
| `always`    | Every run                                            |

Outcomes are recorded either way — `cron history <name>` and `cron status` are the source
of truth. (A live above-prompt notice and desktop notification, as `sched` had, are not
yet wired for cron: a run finishes in its own separate process, which the open session is
not directly watching.)

**Commands run under `sh -c`**, in the directory registered with the job, with stdin on
`/dev/null` and in their own process group — shell aliases, abbreviations, builtins and
Lisp functions are **not** available inside them. Write out the full command, or wrap it
in a script.

A run that overruns its own interval is skipped rather than stacked, and each run is
killed after its `--timeout` (60s by default, capped to the interval for an interval
schedule). A job that was due while nothing was running to run it does **not** fire once
per missed slot on catch-up — everything older than `--catchup` (one hour by default)
collapses into a single run.

Two sessions (or a session and an external tick) racing to run the same job is resolved
by the store itself, not by hoping only one thing is ever watching: whichever claims the
row first runs it, and the other finds nothing left to do.

#### Chat can manage cron jobs

The `!` chat agent has a `cron_manage` tool for the job lifecycle
(`list`/`show`/`history`/`logs`/`incidents`/`status`/`doctor` for reading;
`create`/`update`/`pause`/`resume`/`remove`/`run`/`ack` for writing) through a
tool call instead of the CLI — `execute` cannot reach `cron` itself, since it is
a builtin, not a shell command. It does not cover `setup`, `notepad`, or `tick`.
A job it creates always starts paused.
Every write (`create`/`update`/`pause`/`resume`/`remove`/`run`/`ack`) still
asks a person first, the same as any other tool that changes something.

Full CLI reference, schedule grammar, external-tick setup for each OS, and a
symptom-to-cause debugging table live in the `dsh-cron` skill
(`docs/ai/skills/dsh-cron/`) — install it for the `!` chat agent with
`scripts/install-runtime-skills.sh --target dogesh --profile dogesh-user`.

### Snippets

`Alt+;` opens the snippet list (managed with the `snippet` command) and inserts the
chosen command at the cursor. Typing a character dismisses the list instead of
selecting — this inserts a whole command, so an accidental keystroke should not
commit to one.

A snippet body can carry `{{name}}` or `{{name:default}}` markers. On insertion each
marker is replaced by its default (nothing, when there is no default) and the cursor
lands on the first one. `Alt+n` and `Alt+p` cycle through the remaining stops.

```bash
snippet add deploy 'kubectl rollout restart deploy/{{name}} -n {{ns:default}}'
```

Inserting that gives `kubectl rollout restart deploy/ -n default` with the cursor
after `deploy/`; type the deployment name, then `Alt+n` moves onto `default`. The stops
follow your edits, so filling one in does not throw the others off.

They are dropped once you leave the line — running the command, recalling history,
undo/redo, or opening the editor or a picker.

Note that `Tab` is left alone — it stays completion, so paths can still be completed
while filling in a placeholder.

### Insert Last Argument

`Alt+.` inserts the last argument of the previous command, and each repeat replaces
it with the argument from the command before that. Quoting is preserved, so
`"hello world"` comes back as one argument.

Because history stores one row per distinct command string, the walk is over
*distinct commands*, not over individual executions — the same caveat that applies to
[History Search](#history-search). Adjacent duplicates are skipped so repeated
presses always show something new.

### Directory Stack

`pushd` / `popd` / `dirs` work the way they do in bash: slot 0 of the stack is always
the current directory, so a plain `cd` replaces the top without disturbing what is
underneath.

```bash
dirs -v          # 0  ~/src/doge-shell
pushd /tmp       # /tmp ~/src/doge-shell
pushd ~/notes    # ~/notes /tmp ~/src/doge-shell
pushd            # swap the top two: /tmp ~/notes ~/src/doge-shell
popd             # back to ~/notes
dirs -c          # clear everything but the current directory
```

`dirs` takes `-v` (numbered, one per line), `-p` (one per line), `-l` (full paths
instead of `~`), and `-c` (clear).

Any entry can be addressed by its `dirs -v` number:

```bash
cd -2            # jump to entry 2, rotating it to the top
pushd +2         # same thing
popd +1          # drop entry 1 without moving
```

**One difference from bash**: `+N` and `-N` mean the same thing here — "entry N as
printed by `dirs -v`". bash counts `-N` from the other end, which is a daily papercut
for no real gain. A bare `cd -` still means `$OLDPWD`, unchanged.

Use `cd --help` or `cd -h` to print usage. Use `cd -- --help` or `cd -- -h`
to enter directories with those names.

Use `cd "work tree"` or `pushd "work tree"` for a directory with spaces.
`cd`, `pushd`, and `popd` report extra arguments before changing directories.
`cd --` goes to `HOME`. To enter a directory named `--`, use `cd ./--`
or `cd -- --`. Use `cd ./-2` to enter a directory named `-2` without
selecting stack entry 2.

`pushd` and `popd` go through the same code path as `cd`, so directory frecency (`z`),
`$OLDPWD` and `*on-chdir-hooks*` all keep working.

### Import History

Import command history from another shell (currently fish only):

```bash
# Import from fish shell
dogesh import fish

# Import from a non-default fish history path
dogesh import fish --path /path/to/fish_history
```

The default source is `$XDG_DATA_HOME/fish/fish_history`, or
`~/.local/share/fish/fish_history` when the variable is unset. Use `--path`
for a named fish session or a backup.

The reported count is the number of newly imported occurrences. Running the
import again on an unchanged file reports zero. Dogesh treats copies and
reordered files as overlapping snapshots: for each command and fish timestamp
it keeps the largest number of occurrences seen in any one snapshot. Records
without a valid timestamp form a separate group per command and receive the
time of their first import. Separate files with an identical command at the
same second therefore overlap too.

Older dogesh versions saved only aggregate counts. Importing a file previously
read by one of those versions adds its records once more on the first import
after upgrading. Subsequent imports of that file count only new occurrences.

### Private sessions

Run `dogesh --private` (or `dogesh -P`) to start with empty command and
directory histories. The prompt shows `[private]`. Recall, history suggestions
and directory ranking use only this session's in-memory entries. Exiting
discards them. The saved command ledger, Atuin dual writes, timing statistics
and shell diagnostic log files are disabled, even with recording enabled in
config.lisp. Automatic AI suggestions, explanations, fixes and desktop
command notifications are also disabled. `timing` is unavailable.
`--notebook` conflicts with this mode.
Use `dogesh --private -c 'history --json'` to query an empty history.

Startup configuration still runs. Add `--no-config` to skip it. Explicit
saves and redirects, AI requests, terminal scrollback, and external programs
(including another shell you start yourself) can still retain data.
Opening a private session leaves existing saved history intact.

### `history` Command

Search submitted shell commands with text and metadata filters. Chat and task
prompts (`!` and `!&`), standalone `blocks explain N` requests, and inline AI
explanations stay out of command history. Accepting a suggestion only edits the
input buffer. Submitting the command records it. For `command |! question`,
history records the command that ran. History searches also omit recognizable
AI requests saved by older versions. Commands explicitly imported from fish or
submitted through `history record` keep their source shell's spelling, including
a leading `!`.

```bash
# Search by text
history cargo

# Show recent failures
history --status failure

# Find project commands containing cargo whose latest run exited with 101
history --since 2h --exit 101 --scope project cargo

# Include earlier matching runs recorded in the ledger
history --author all --since 2h --exit 101 --scope project cargo --json

# Show slow commands in the current project with metadata
history --scope project --slow 1000 --verbose

# Query append-only ledger events by provenance
history --author human --json
```

`--scope` accepts `global`, `session`, `cwd`, and `project`. Search words form one phrase, so `history git status` and `history --query "git status"` return the same matches.
Use `history -- --status` to search for a literal flag. Invalid filters produce a diagnostic and exit status 1.
The aggregate search includes the full saved history and any entries still in memory.
The limit applies after filtering and defaults to 200, with a minimum of one.

Use `--since` with a positive integer and `s`, `m`, `h` or `d` for seconds,
minutes, hours or 24-hour days. The window includes both the cutoff and the
time the query started. `--exit` matches a known exit code from 0 through 255.
An unknown exit code never matches `--exit 0`. All filters must match.

By default, dogesh tests only the latest run of each distinct command
(`when` in JSON). If `cargo test` failed and then succeeded, the earlier
failure appears only with an explicit ledger search such as `--author all`
and only if it was recorded. Ledger searches check each recorded execution
(`started_at` in JSON). They never fall back to aggregate rows.

To opt in to the append-only command
ledger, add `(pref-command-ledger "metadata")` to `config.lisp`; use `"output"`
only when captured output should be inspected, redacted, and retained (64 KiB
per event, at most 10,000 events, 90-day retention). The default `"off"` and
`"metadata"` modes do not inspect or store command output. External agents can
record provenance with `history record --json '<event>'`. These events appear in
ledger queries by author. Aggregate rows describe commands submitted to the shell. Optional Atuin
dual-write is enabled with `DOGESH_ATUIN_DUAL_WRITE=1`; failures run off the prompt
path and never block a command.

From another shell, `dogesh -c 'history --json'` reads saved history without
recording the query. Use `history --help` to see the same options in either mode.

### `doctor` Command

Inspect the current shell setup and project context.

```bash
# Run all diagnostics
doctor

# Focus on one area
doctor display
doctor display --json
doctor ai
doctor hooks
doctor project
doctor skills
doctor setup
doctor fix
doctor validate

# Show command help
doctor --help
```

`doctor` reports on configuration files, AI settings, AI chat hook configuration, MCP connection counters, project marker files, common developer runtimes found in `PATH`, performance/cache state, the skills this shell would load (and anything wrong with them), runtime Skill drift, setup readiness, and focused validation commands for changed files. `doctor fix` creates safe missing setup files and directories such as `config.lisp`, runtime skills, and completion directories.

`doctor config` shows the outcome of the latest startup or `reload` attempt
and the settings currently in effect. `doctor config --json` reports the
outcome as `details.config.load_status` (`loaded`, `missing`, `read_failed`,
`evaluation_failed`, or `null` if no attempt was made). The report does not run
the configuration again.

`doctor display` shows the `DISPLAY`, `WAYLAND_DISPLAY`, and `XDG_SESSION_TYPE`
values exported to child processes. If both display variables are empty or
unset, it looks for `wayland-<number>` sockets in `XDG_RUNTIME_DIR`. With one
candidate it suggests an export for this host's desktop. Over SSH, that
desktop belongs to the remote host. The check never connects to a socket
or changes the environment.

`doctor display --json` reports `details.status` as `configured` (a display
variable is set), `missing` (a local socket was found without a display
variable), or `unconfigured` (neither was detected). The same result appears
in `doctor --json` under `details.display`.

### `help` Command

Search built-in commands and show command-specific usage.

```bash
help
help doctor
help project
help keys
help --search ai
```

### Jump to a file's directory

Run `cdf` to search for a file below the current directory. For example,
`cdf main.rs` starts the picker with `main.rs` in the search field.
Only the first argument is used, so quote a query with spaces. Press Enter
to change to the selected file's parent directory, even for a single match.
Esc, Ctrl+C or accepting no match leaves the directory unchanged.

`Alt+o` opens the same picker while keeping the current command line intact.
The key binding action is `change-to-file-directory`. File listing uses
`fd --type file` (or `fdfind`) with its usual hidden-file and ignore rules.

### Move to an ancestor

Use `up` for the parent, `up 3` for three levels, or `up src` for the
nearest ancestor named `src`. The current directory is excluded from name
matching. Counts must be positive and cannot go above the filesystem root.
`up --root` uses Git to find the current worktree root. Use `cd -` to return.

### Find and edit a file

Run `ef` to search files under the current directory with the same
`fd` or `fdfind` picker as `cdf`. Enter opens the selection and Esc cancels.
The shell stays in the same directory. An existing file path opens directly.
Otherwise the argument seeds the search. Quote a query containing spaces.

```sh
ef main
ef src/main.rs
ef --new "design notes.md"
ef --terminal --changed
ef --emacs --recent main
ef --grep 'fn main'
ef --grep TODO --changed
ef -- -filename
```

- `--grep PATTERN` runs ripgrep (`rg`) under the current directory. Filter
  matching lines in the picker and preview two lines on either side.
  Enter opens the match at its line in Vim, Nano, Emacs or VS Code. Other
  editors may open the file without jumping. Esc or no matches opens nothing.
  Add `--changed` to search the full contents of changed files throughout
  the Git worktree. Narrow the regex if the JSON output exceeds 16 MiB.
- `--new` passes the path straight to the editor. Save there to create the file.
- `--changed` searches existing files with staged, unstaged or untracked
  changes throughout the Git working tree.
- `--recent` searches the last 100 distinct paths opened successfully by
  `ef` in this shell. Missing files are skipped. The list stays in memory.

The editor comes from `VISUAL`, then `EDITOR`. Use `--terminal` to skip
`VISUAL` and use your terminal editor from `EDITOR`. With no applicable
setting, dogesh tries `emacsclient -nw`, `vim` or `nano` in that order.
Use `--emacs` for a graphical frame with the same display handling as
[`ed`](#open-a-repository-in-emacs). File pickers need an interactive
foreground shell.

### Choose a branch or inspect a commit

`gco feature` opens the branch picker with an editable search for
`feature`. Quote multiple search terms or use `gco -- -fix` for a query
starting with a dash. Enter checks out the selected branch. Esc or accepting
no match leaves the branch unchanged. A query always opens the picker,
even with one candidate. Plain `gco` retains its single-branch shortcut.

`glog --show` displays the selected commit with `git show` and leaves HEAD
and the worktree alone. For example, try `glog --show --all -n 100`.
Select with `sk` or `fzf`, or enter a number at the fallback prompt.
Without `--show`, `glog` asks for confirmation before checkout.

### Jump to a local repository

`gcd` opens a searchable list of local repositories, including ones you have
never visited. Install `rrc` on your PATH. The picker uses the built-in skim
library and needs no separate `sk` executable.

```bash
gcd                 # Browse all paths from rrc list
gcd doge            # Start with an editable query
gcd "pyspa doge"    # Use several search terms in one argument
gcd --list          # Print paths without changing directory
gcd --dirty doge    # Search changed worktrees by path or branch
gcd --dirty --list  # Print only paths with local changes
gcd --ahead         # Commits on the local side
gcd --behind doge   # Commits on the upstream side, with a query
gcd --diverged --list  # Commits on both sides
```

Only the first query argument is used. Put `--` before a query starting with
`-`. Press Enter to change directory, even for a single match. Esc, Ctrl-C
and Enter with no match leave the current directory unchanged. A successful
move updates directory history and runs the usual `cd` hooks. Use `cd -`
to return. For scripts use `gcd --list`, which writes one path per line.

With `--dirty`, staged, unstaged, untracked or conflicting files qualify.
The picker shows the path, branch and change counts. Being ahead of upstream
alone does not qualify. Unavailable paths produce warnings. The picker still
offers valid matches and `--list` reports partial results with status 1.

Choose one filter. `--ahead` and `--behind` each include diverged branches.
`--diverged` requires both counts to be positive. These filters compare the
current branch with its locally known upstream without fetching. They skip
repositories with no comparison. The picker shows ↑ ahead and ↓ behind.
Use `--list` before or after a filter to print only paths.

### Push or pull a selected branch

```sh
gpush feature
gpull
gpull --ff-only main
```

These interactive commands list local remote-tracking refs in the usual
`remote/branch` layout. They skip symbolic refs and names with no unique
configured remote. Fetch first to refresh the list. Enter selects a branch
even for a single match. Check the direction and type `y` or `yes` to proceed.
Esc in the picker or an empty answer cancels.

`gpush` sends the current HEAD to the selected branch with an explicit
destination refspec and disables automatic tag following. The confirmation
appears on the controlling terminal even with output redirected.
`gpull` pulls the selected branch into the current
branch with `--ff-only --no-rebase`, even when no flags are supplied.
Neither command switches branches or sets the upstream. Both require a
checked-out branch.

### Inspect pull request checks

Use `gpr` with an authenticated GitHub CLI. Omit the PR number to use
the current branch. Both `--watch` and `--failed` imply `--checks`.
The existing `-w` option opens the PR list in a browser.

```sh
gpr --checks
gpr --checks 42 --watch
gpr --failed 42
gpr --watch --failed
```

The report includes job names, available durations and links for failures
and cancellations. `--failed` filters the rows but keeps the overall counts.
`--watch` fixes the PR number at startup, polls every ten seconds and prints
changes until no checks are pending, even after a failure. Interactive
completion notifications follow the shell's existing auto-notify setting
and duration threshold.

The exit status is 0 for passed or skipped checks, 1 for failures,
cancellations or errors (including no reported checks), and 8 for pending
checks without failures. Ctrl+C stops the watch with status 130. These commands never merge a PR.

### Review today's commits

`gtoday` counts commits, added lines and deleted lines in the current
repository. Use `gtoday --all` for a table and total across distinct paths
in `rrc list`, or `gtoday --all --json` for `repositories` and `total`.
Each checkout counts its own HEAD history, so separate worktrees may share
commits. No fetch occurs.

Git filters by commit time from local midnight to now. This uses
`git log --since-as-filter` to include commits even when timestamps are
out of order. Scanning large histories can take time. The author email
must match that checkout's Git `user.email` (case insensitive). Binary
changes count toward commits but add no lines. A missing identity or an
unreadable repository produces an error and exit status 1. The total
includes only successful rows.

### Check the status of local repositories

`gstatus` reports the current branch and working tree changes for every path
from `rrc list`. The changes column counts staged, unstaged, untracked and
conflicting entries. As in `git status`, a file can have both staged and
unstaged changes, and an untracked directory counts as one entry.

AHEAD and BEHIND compare the current branch with its locally known upstream.
The command does not fetch. A dash means no comparison is available, such
as when the branch has no upstream or HEAD is detached.

`gstatus --json` prints an array with the path, branch, upstream and counts.
Unavailable comparisons use `null`. If a repository cannot be inspected,
its row contains the path and error. The command reports the other rows
and exits with status 1.

### Open a repository in Emacs

Use `ed`, `ed doge` or `ed --list` with the same picker as `gcd`. Enter opens
the selected directory in a new graphical Emacs frame and leaves the shell
in its original directory. Start an Emacs server first and put `emacsclient`
on your PATH. The client uses `--create-frame --no-wait`.

On Linux, local Herdr sessions refresh the X11 display and authorization
from the systemd user environment for this invocation only. Forwarded
displays are preserved. Native macOS frames require no X11 setup.

Both builtins require the parent session. For pipelines use `rrc list`.
To run the traditional `ed` text editor, use its absolute executable path.

### Switch between Git worktrees

Run `gwt --switch` and filter by branch, path or last command. The picker
marks the current tree with `*` and shows the last recorded command and exit
status in each tree, including its subdirectories. Detached trees show a
commit ID. Enter changes directory through the usual shell hooks. Esc cancels.
To recall a command separately, open Ctrl+O and press Enter on its block.

`gwt --switch --json` lists the same targets without moving. Only local Git
registrations and this session's retained history are used. Bare, missing and
prunable worktrees are omitted. Linked trees must point back to the same Git
repository. History matches the `.git` identity recorded when the command
started, so replacing a tree at the same path does not transfer its history.
A missing or unverifiable history match
shows as no record. Commands are shortened and common secrets are masked,
but the list may still contain private arguments. Plain `gwt` keeps Git's list.

### Project Onboarding

Register the current project and inspect what dogesh can activate or run.

```bash
pm init
pm status
pm status --json
pm explain node
pm explain python3 --json
pm activate --provider auto --dry-run
pm activate --provider auto
task --json
task cargo:test -- --nocapture
```

Use `pm add [path] [name]` to register another project. Run `pm list` to see
projects by last access, `pm work <name>` to switch, or `pm jump` (`pj`) to pick
one interactively. Entering a project via these commands or `cd` sets
`DOGESH_PROJECT` and triggers the Lisp hooks in `*on-project-switch-hooks*`.

`pm status` reports the activation provider, mise trust, lockfile and missing
tools, Dev Container detection, runtimes and tasks. Preview changes to
`.env`, allowed `.envrc`, virtual environments and PATH with
`pm activate --dry-run`. Sensitive values are masked. The provider can be
`auto`, `native` or `mise`. For trusted or conservatively classified safe mise
projects, activation can overlay `mise --no-hooks env --json`. It never runs
`mise trust`, installs tools or runs mise hooks automatically.

### Verification status

Choose exact task IDs from `task --list`. Registering a task is local to the
current project and shell session. Run it separately when ready.

```sh
pm verify test npm:test
pm verify lint npm:lint
pm verify build npm:build
task npm:test
pm verify
pm verify --json
```

Project Cockpit shows the same verification rows. Each row describes one
task, never the entire project. Only an actual `task` invocation without
forwarded arguments counts. A filtered run leaves the previous result alone.
The last 100 distinct project/task results are retained in memory. Runs
before registration have a last outcome but an unknown relationship to the
current files. A missing record shows as `not run`. Use `pm verify --clear`
to remove this project's registrations and results.

For a registered run, dogesh compares the starting file metadata with the
current state. Results show `passed`, `failed`, `changed since run` or
`unknown`, alongside the last exit code and time. In Git the scope includes
HEAD, the index, tracked files and non-ignored untracked files throughout
the worktree. Outside Git the scope is the project tree. Metadata includes
inode, size and modification/change times. Generated files can change it.
Ignored files, environment changes and external dependencies are outside
the Git comparison. Incomplete scans, Git warnings, tasks run outside the
project root, links to paths outside the snapshot
and limits (20,000 paths or a two-second scan budget) yield `unknown`.

### Explain runtime selection

`pm explain node`, `pm explain python` and `pm explain python3` show the
project's requested version and source file, then the shell's current
resolution order from `type -a`. The first entry wins. Alias bodies and
environment values are omitted. The activation notes summarize possible
changes from project files, virtual environments and mise. They do not
apply them, run hooks or invoke any tool to check versions. An executable
may itself be a shim. In `--json` mode, `actual_version` is therefore null.

### Task Catalog

`task --json` exposes a stable `id/source/name/command/description/cwd` schema.
Task discovery requires a UTF-8 working directory because the runner uses
the exact `cwd` string to enter the project.
Run a task unambiguously with `task <source>:<name> -- <args>`. Static project
file parsers remain the fallback. When installed, mise, Nx, and Turbo providers
prefer their official JSON output with a bounded timeout. Results are cached by
project input metadata plus runtime/provider identity, and Nx/Turbo continue
to own graph, affected, and artifact-cache behavior.

For example, `task npm:test -- --watch` invokes `npm run test -- --watch`.
Arguments for other providers are forwarded using that runner's native syntax.

### `include` Command

Source a bash script and import its environment variables into the current shell session.
Useful for loading `.env` files or setup scripts.

```bash
include setup.sh
```

### Managing Abbreviations

Use `abbr -a g git` to define a global abbreviation. To expand `co` only after
`git`, run `abbr -a --command git co checkout`. Run `abbr --show` to see the
expansions. When scoped entries exist, the command column shows their scope;
a blank cell means global. Use `abbr -e --command git co` to remove just the
Git definition. A global `co` and definitions for other commands stay available.

### Resume work

Run `resume` or press `Ctrl+x r` to search recent directories and commands.
Each row shows a directory, the exit code in brackets and the last eligible
command. Enter changes directory and places that command in the editor.
Edit it before pressing Enter again to run it. Esc keeps the current draft
and directory. Selecting a row replaces the whole draft.

```sh
resume doge          # Start with a fuzzy search
resume --cd doge     # Change directory only
resume --list doge   # Print rows containing doge, ignoring case
```

The picker uses up to 5,000 recent command history entries. History keeps
the latest location for each distinct command. Only existing directories
with a completed, single-line command are offered. Navigation commands such
as `cd` and `gcd`, `exit` and `resume` itself are skipped. Private sessions
use their own in-memory history.

### Key Bindings

Type a command and a space, then use a picker to insert one quoted argument.
For example, after `docker logs `, press `Ctrl+x`, release it and press `d`.
Enter inserts the name and leaves the command ready to edit. Esc cancels.
Insertion requires a free argument position outside quotes, redirects and aliases.

| Keys | Action for `bind` | Selection |
| --- | --- | --- |
| `Ctrl+T` | `insert-file` | File path from `fd` or `fdfind` |
| `Ctrl+x p` | `insert-pid` | PID by process name or number |
| `Ctrl+x g` | `insert-branch` | Local Git branch |
| `Ctrl+x d` | `insert-container` | Running Docker container name |
| `Ctrl+x r` | `resume` | [Resume work](#resume-work) in a recent directory |
| `Ctrl+x f` | `open-file` | Open a file with `ef` and keep the draft |

For other sources, use [`pick` in a structured pipeline](structured-pipelines.md#pick-values-interactively).

- `Tab` - Context-aware completion
- `Ctrl+R` - Interactive history search using the current input as the query (see [History Search](#history-search))
- `Ctrl+C` - Cancel current command (press twice to exit shell)
- `Ctrl+D` - End of input (exit) on an empty line, delete the character under the cursor otherwise
- `Ctrl+Z` - Suspend the foreground command or pipeline. At an empty primary prompt, resume the most recently stopped job. You can also use `fg` to resume a stopped pipeline as a single job.
- `Ctrl+O` - Open the [Block Browser](#block-browser) over this session's commands and their output
- `Ctrl+L` - Clear the screen and redraw the current draft, preserving the cursor and undo history
- `Home` / `End` - Move to the beginning / end of the line (same as `Ctrl+A` / `Ctrl+E`)
- `Delete` - Delete the character under the cursor
- `Ctrl+K` - Delete from cursor to end of line
- `Ctrl+U` - Delete from cursor to beginning of line
- `Ctrl+W` - Delete word backward
- `Ctrl+Y` - Yank back the text removed by the last `Ctrl+K` / `Ctrl+U` / `Ctrl+W`
- `Ctrl+_` - Undo the last edit (moving the cursor or crossing a word boundary starts a new typing step)
- `Alt+/` - Redo
- `Alt+.` (or `Alt+_`) - Insert the last argument of the previous command; press again to walk further back
- `Alt+;` - Pick a snippet and insert it at the cursor
- `Alt+n` / `Alt+p` - Jump to the next / previous `{{placeholder}}` of an inserted snippet
- `Alt+o` - Change to a file’s directory without replacing the draft (`cdf`)
- `Alt+x` - Open Command Palette
- `Esc` (double press) - Toggle `sudo` prefix for the current command
- `Ctrl+x Ctrl+e` - Edit the complete command, including continuation lines, in `$VISUAL` or `$EDITOR`. Quote paths or arguments containing spaces in the editor setting. Closing without changes preserves the cursor and undo history

All of the above are defaults and can be changed — see [Custom Key Bindings](#custom-key-bindings).

- `Alt+Enter` - Run the complete command in the background with the same abbreviation expansion as Enter. An unfinished command opens a continuation prompt
- `Alt+s` - Force AI suggestion
- `Alt+e` - Explain the current command with AI
- `Alt+I` - Inspect the current inline suggestion without accepting it
- `Alt+[` / `Alt+]` - Rotate through suggestions
- `Alt+w` - Wrap the current input with `ai-watch --`
- `Alt+m` - Open Macro Recorder

### Command Palette

Press Alt+X and type part of an action name. You can run Doctor Setup or
Fix, inspect a project, browse output history or perform Git operations.
You can also run `safe-run` on the current input or choose the action that
generates completion JSON for the current command. AI actions can explain a command, diagnose an error, suggest
improvements or describe a directory. Add actions with the Rust `Action`
trait or Lisp `register-action`.

### Command Suggestions

When a command is not found, dogesh can suggest close command names. If the current directory exposes tasks through the built-in task runner, task suggestions may also appear as `task <name>` candidates.

After a failed command, `Alt+f` first uses the local deterministic Quick Fix
engine (command/Git typos, missing upstream, occupied port, local execute bit,
and missing project runtime). It only falls back to the optional AI fixer
when no deterministic candidate exists. Suggestions only replace the input.
They are never executed automatically. The same engine is available for old
failures through `blocks fix <N> [--json] [--ai]`. Port fixes require an
explicit `:PORT` or `port PORT` diagnostic so version, PID, and errno numbers do
not become accidental kill suggestions.

### Macro Recorder

1. Press Alt+M to open recent command history.
2. Move with Up and Down. Press Tab to toggle each command and Enter to confirm.
3. Give the macro a name such as `project-status`, then run it by name.

The recorder saves a Lisp function in `config.lisp` for use across sessions.

```lisp
(fn project-status ()
  (sh "pwd")
  (sh "git status --short"))
```

### Terminal integration

Inside VS Code, dogesh emits each OSC 633 command marker once in A/B/E/C/D order,
plus Cwd and HasRichCommandDetection properties. Prompt redraws do not duplicate
the B marker. Other terminals keep the existing OSC 133 and OSC 7 integration.

### Custom Key Bindings

Keys can be rebound from `config.lisp`:

```lisp
(bind "ctrl-g" "cancel-completion")
(bind "alt-." "insert-last-argument")
(bind "ctrl-x s" "insert-snippet")   ; multi-key chords work
(bind "f5" "trigger-completion")
(unbind "ctrl-x ctrl-e")             ; back to the built-in meaning
```

`list-bindings` shows what is configured and `list-bind-actions` every name `bind`
accepts. Both are Lisp functions, so from the prompt they go through `lisp`:

```bash
lisp "(print (list-bindings))"
lisp "(print (list-bind-actions))"
```

Key syntax is `[modifier-]*key`, with `-` or `+` as the separator. Modifiers are
`ctrl`/`c`, `alt`/`m`/`meta`, `shift`/`s` and `super`. Key names are a single character
(`a`, `.`, `/`) or one of `enter`, `tab`, `shift-tab`, `space`, `esc`, `backspace`,
`delete`, `insert`, `home`, `end`, `pageup`, `pagedown`, `up`, `down`, `left`, `right`,
`f1`–`f12`. Chords are strokes separated by spaces.

**A bound key wins unconditionally.** Several built-in bindings are context-sensitive —
`Right` accepts a suggestion when one is showing, `Esc` toggles `sudo` only when no
completion is open, `Ctrl+D` is EOF only on an empty line. Rebinding such a key replaces
all of that with the single action you named. This is the same rule as zsh's `bindkey`
and fish's `bind`.

If the name is not a built-in action it is taken as a Lisp function, called with the
current input and cursor position. Returning a string inserts it at the cursor;
returning anything else leaves the buffer alone:

```lisp
(fn insert-date (input cursor)
  (sh! "date +%Y-%m-%d"))
(bind "ctrl-t" "insert-date")
```

The call is synchronous, so a slow function blocks the prompt — the same caveat as
Command Palette Lisp actions.

`Ctrl+x Ctrl+e` (edit in `$EDITOR`) is itself a default binding and can be unbound or
moved. A chord that goes nowhere (`Ctrl+x q`) drops the prefix and lets the second key
do its normal job, so a stray `Ctrl+x` never costs you a keystroke.

### Stash and restore unfinished input

To set a command aside while you run another one, add bindings like these to
`config.lisp`. Neither action has a default key.

```lisp
(bind "ctrl-x j" "stash-input")
(bind "ctrl-x k" "restore-input")
```

Press Ctrl+X then J to move the current input into a single session-only slot.
An empty command or an occupied slot leaves the input unchanged. After running
another command, press Ctrl+X then K at an empty primary prompt to retrieve it.
Restore leaves a nonempty prompt or a continuation prompt untouched.

The restored command is editable, including earlier continuation lines. Its
cursor and undo/redo history come back with it, and the slot becomes free.
Neither action runs the command, adds it to history, requests completion or
sends it to AI. The slot is lost when you exit dogesh.

### History Search

`Ctrl+R` opens a full-screen history picker, seeded with whatever you have already typed.
The Command Palette (`Alt+x` → **Search History**) opens the same picker.
Each row shows the exit status, duration, age and directory of the command, so a failed or
slow run is recognisable at a glance. Narrower terminals drop the optional columns, keeping
the status glyph and the command itself.

The filters that the `history` command exposes as flags are available as live toggles:

- `Ctrl+R` - cycle scope: `global` → `session` → `cwd` → `project`
- `Ctrl+S` - cycle status: `any` → `failure` → `success`
- `Ctrl+T` - show only commands that took a second or more
- `Ctrl+E` - switch between distinct commands and executions when the command ledger is enabled
- `Up` / `Down`, `Ctrl+P` / `Ctrl+N`, `PageUp` / `PageDown`, `Home` / `End` - move the selection
- `Ctrl+U` - clear the query
- `Enter` - put the command in the input buffer (it is never executed for you)
- `Esc`, `Ctrl+C`, `Ctrl+G` - cancel and leave the input untouched

The status line reports the active filters and how many entries match, e.g.
`commands  scope:cwd  status:failure  slow:off  (12/5000, last run)`.

**`last run`**: history is stored one row per distinct command string, carrying only the
metadata of its most recent execution. `scope:cwd` therefore means "commands whose *last*
run was in this directory", not "every command ever run here", and the exit status and
duration shown are those of that last run.

Distinct commands remain the initial source. With `(pref-command-ledger "metadata")`
or the existing `"output"` opt-in enabled, `Ctrl+E` switches to the newest 5000 recorded
executions, preserving repeated commands and each run's time, status, duration, cwd,
session and author. The footer identifies the source and selected execution's author;
wide terminals also show authors in the rows. Switching sources preserves the query
and filters and resets the selection. The picker reads metadata only, never stored output.
With the current ledger preference `"off"`, it does not read or offer old execution data.
If the execution snapshot cannot be read, the footer reports it as unavailable and
distinct-command search remains usable.

Execution project scope resolves the stored cwd against **current filesystem** repository
markers the first time that scope is needed, then caches it for the picker session.
Moved or deleted repositories and changed markers can therefore differ from the original
execution's project. Both sources use bounded snapshots; older matching rows may fall
outside the newest 5000 entries.

Set `DOGESH_HISTORY_PICKER=skim` to fall back to the previous skim-based interface.

At the prompt, `Up` and `Down` walk through history, filtering by the input
present when the search started. Moving past the newest match restores the
original input and cursor. Editing a recalled command starts a new draft.

### Completion Selection

At the prompt, Tab and Shift-Tab start completion at the cursor. Directory-only
arguments such as `cd` and `git -C` offer directories. Options with a
declared set of values, such as `rg --color`, complete from that set. At a
command position, completion includes shell aliases, builtins, exported Lisp
commands, and executable names on PATH.

If you see `PATH scanning…`, wait for `PATH ready · Tab again`, then press
Tab again. The second hint appears even if the scan found no commands.
Editing or Escape clears the hint. It needs room on the row and works with
the status line disabled.

Press Alt+I (`inspect-suggestion`) to preview the full logical input after
Right. It shows the insertion position and the half-open character range of
the added text, counting from zero. Matching sources already in memory are
grouped. History, completion and AI are distinguished when known. The
preview uses the current inline suggestion only and runs no extra providers.
It prints the line in terminal scrollback, so take care with private inputs.

While a suggestion is visible at the end of the line, Right or Ctrl+F accepts
the whole suffix and Ctrl+Right accepts the next shell word, including quoted
or escaped spaces such as `space\ name.txt`. Esc dismisses the suggestion until
the next edit or an explicit completion request. AI prompt text and shell
comments suppress automatic suggestions.
`(set-suggestion-mode 'off)` disables automatic suggestions. Tab and explicit
AI actions are still available.

In the inline completion chooser, Home/End select the first/last displayed
candidate and PageUp/PageDown move by a screen-sized step. Shift-Tab moves
backward. Esc or Ctrl-C closes the chooser without starting another completion
source. Pasting or using an editing shortcut such as Ctrl-A closes the chooser
and applies that original input to the command line.

Command-backed Lisp completions use the shell's exported environment and current
directory, with a 1.5-second timeout and a 1 MiB stdout limit. While waiting,
Esc/Ctrl-C cancels the helper; other input cancels it and returns to normal editing.

### Fish Completion Fallback

TAB completion calls `fish -c 'complete -C ...'` automatically when `fish` is available in `PATH`. Leave `DOGESH_COMPLETION_FISH_FALLBACK` unset for auto mode, set it to `1`, `true`, `yes`, or `on` to force it on, or set it to `0`, `false`, `no`, or `off` to disable it. This fallback runs in eligible argument and option positions with a timeout. Its results are cached and combined with built-in JSON and project-aware candidates. Command names and explicitly constrained values use their own candidate sources.

Built-in dynamic providers also complete live resource identifiers for supported tools such as `gh`, `glab`, `argocd`, cloud CLIs, Vault, Nomad, Terraform/OpenTofu, rclone, and restic. They invoke only read-only listing commands, run off the prompt thread, use a five-second command timeout and a 30-second cache, and quietly return no candidates when a CLI is missing, unauthenticated, or unavailable. Provider diagnostics report cache age and errors but never include tokens, passwords, or fetched secret contents. Additional providers cover 1Password (`op item get/edit/delete`), Vagrant installed boxes (`vagrant box remove/repackage`, `vagrant init`), and `.envrc` files plus their containing directories discovered from the working directory chain for `direnv allow/deny/edit`.

Linux operations use the same dynamic completion path for systemd units and machines, journal identifiers, network namespaces and links, firewall profiles, storage resources, processes, kernel modules, audit keys, SELinux modules and booleans, wireless devices, device subsystems, and the login shells listed in `/etc/shells`. Arch Linux definitions cover `yay`, `paru`, `paccache`, `pacdiff`, `pactree`, `pacman-conf`, `pacman-key`, `pkgctl`, repository database tools, devtools chroot commands, `namcap`, and `snapper`. `yay` and `paru` deliberately reuse only the local pacman databases: sync operations complete repository packages, removal operations complete installed packages, and completion never performs an AUR network search. Snapper configurations and snapshots, pacman repositories, and mkinitcpio presets are discovered with read-only local probes. A `systemctl.unit` provider scope narrows candidates to a single unit type, so `systemd-run --slice` offers slices rather than every unit. Candidates reflect the current host while read-only probes remain cached and run outside the prompt thread.

Custom JSON `Script` completion templates receive `COMMAND`, `CURRENT_TOKEN`,
`SUBCOMMAND`, and `ARG_0`, `ARG_1`, etc. as environment variables in `/bin/sh`.
Use `"$ARG_0"` or `"$CURRENT_TOKEN"` to preserve spaces and wildcard characters.
Single quotes (for example, `'$ARG_0'`) produce literal text. This replaces the
older textual placeholder substitution: templates that depended on expansion
inside single quotes must switch to double quotes. Values retain their source
spelling and are never inserted into the template as executable shell code.

Developer toolchains are covered as well: `rustup` components and targets, crates installed with `cargo install`, `cargo` test and bench targets, `cargo nextest`, `cargo watch`, `sccache`, `bacon`, Jujutsu (`jj`), PDM, Pipenv, Pyright, Biome, golangci-lint, GoReleaser, Delve, Meson, watchexec, and ghq, in addition to the existing language and editor tools. Dynamic candidates include Jujutsu bookmarks, revisions, and workspaces; Meson targets; golangci-lint linters; ghq repositories; and scripts or jobs declared by bacon, PDM, and Pipenv. Definitions that live in project files — `bacon.toml` jobs, `pyproject.toml` PDM scripts, `Pipfile` scripts, `noxfile.py` sessions, `tox` environments, `hatch` environments, `pre-commit` hook ids, and `just` recipes and `make` targets through the shared project task provider — are parsed directly, so completion never imports or evaluates project code. Local CLI probes use a one-second cache and two-second error backoff; missing tools, permission failures, timeouts, and malformed output safely produce no dynamic candidates.

### Built-in completion definitions

Completion definitions for platform-specific tools (`systemctl`, `journalctl`, `pacman`,
`brew`, …) ship on every platform and simply produce no candidates where the tool is
absent, so a Linux-only definition never gets in the way on macOS.

Built-in CLI definitions include [Herdr](https://herdr.ink/docs/cli-reference),
[mise](https://mise.jdx.dev/cli/),
[Google Workspace](https://github.com/googleworkspace/cli) (`gws`), and
[Pi](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/cli.md)
(`pi`). Dynamic completion offers saved Herdr machine labels/IDs and session
names (`herdr.machine`, `herdr.session`), available mise registry tools
(`mise.registry_tool`), installed plugins (`mise.plugin`), installed tools
(`mise.tool`), and project task names (`project.task`). The CLI-backed lists use
read-only queries through the shared bounded subprocess and cache path.

Omarchy completion includes nested commands and aliases from Omarchy 4.0.0.alpha.
`omarchy theme set` and `omarchy theme dir` suggest installed theme names
from `omarchy theme list --folders`.

Other definitions support [Unity CLI](https://github.com/Unity-Technologies/skills/blob/main/skills/unity-cli/SKILL.md)
for Editor installation, projects and agent skills, [Codex](https://developers.openai.com/codex/cli/reference)
for sessions, execution and app-server commands, [Claude Code](https://code.claude.com/docs/en/cli-reference)
for sessions, MCP and plugins, and [Emacs](https://www.gnu.org/software/emacs/manual/html_node/emacs/Emacs-Invocation.html)
for startup and Lisp-loading options. File and directory arguments use path completion.
