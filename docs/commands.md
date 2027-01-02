# Built-in commands

[← README](../README.md) · [Usage](usage.md) · [Configuration](configuration.md)

Run `help` to browse built-ins, `help project` to inspect a command, or
`help --search ai` to find related commands. Use `help keys` for shortcuts.

## Shell and configuration

| Command | Description |
| --- | --- |
| `exit` | Exit the shell |
| `help` | Show command details and search built-in commands |
| `doctor` | Diagnose config, display, AI, hooks, MCP, project, runtime, skills, safety, setup, and dev validation state |
| `reload` | Reload shell configuration |
| `include` | Execute a bash script and import environment variables |
| `lisp` | Execute Lisp expressions |
| `set` | Set shell variables (`set KEY VALUE`, `set -o/+o pipefail`) |
| `var` | Manage shell variables |
| `read` | Read input into a variable |
| `export` | Set export attribute for shell variables |
| `unset` | Remove variables and their export attributes with `unset [-v] [--] NAME...` |
| `add_path` | Add path to PATH environment variable |
| `abbr` | Configure abbreviations |
| `alias` | Configure command aliases |
| `unalias` | Remove named aliases with `unalias [--] NAME...` or clear all aliases with `unalias -a` |
| `comp-gen` | Generate or audit command completion JSON (`--stdout`, `--check`, `--audit`, `--list-dynamic-providers`) |
| `output-gen` | Generate or audit `\|:` output-schemas (`--stdout`, `--force`, `--check`, `--audit`) |

## Directories and projects

| Command | Description |
| --- | --- |
| `cd` | Change directory |
| `z` | Jump to frequently used directories (use `-i` or `--interactive` for selection, `-` for previous directory, `-l` for list) |
| `pushd` | Push a directory onto the directory stack and change to it |
| `popd` | Pop a directory off the directory stack and change to it |
| `dirs` | Show the directory stack |
| `bookmark` | Bookmark management command |
| `project` | Project management (see also `pm`, `pj`) |
| `pm` | Project Manager (init, status, explain, verify, add, list, remove, work, jump, activate, activate --dry-run) |
| `pj` | Jump to a project (alias for `pm jump`) |
| `task` | Task runner command |

## History and output

| Command | Description |
| --- | --- |
| `history` | Search and filter command history |
| `out` | Display captured command output history |
| `blocks` | List, inspect, rerun, and explain session command blocks |
| `tm` | Search and retrieve past command outputs |
| `timing` | Show command execution statistics |
| `snippet` | Snippet management command |
| `notebook-play` | Play a notebook file (execute code blocks interactively) |

## Jobs and automation

| Command | Description |
| --- | --- |
| `jobs` | Show background jobs |
| `fg` | Bring job to foreground |
| `bg` | Send job to background |
| `procs` | Interactive process viewer |
| `trigger` | Monitor file changes and execute commands (saves output to history) |
| `cron` | Create, edit and run scheduled jobs — shell commands |

## Git, GitHub and editors

| Command | Description |
| --- | --- |
| `ef` | [Open a file](usage.md#find-and-edit-a-file) by path, fuzzy search, Git changes or recent files |
| `glog` | [Select a commit](usage.md#choose-a-branch-or-inspect-a-commit) to check out or inspect with `--show` |
| `gcd` | [Choose a local repository](usage.md#jump-to-a-local-repository) or filter with `--dirty` |
| `gtoday` | [Count today's commits and changed lines](usage.md#review-todays-commits) in one repository or across `rrc list` |
| `gco` | Choose a Git branch with an optional search query |
| `ga` | Git add with interactive file selection |
| `gpr` | Check out or create GitHub pull requests and monitor CI with `--checks`, `--watch` and `--failed` |
| `gwt` | Git Worktree management (add, list, --switch, remove) |
| `gh-notify` | View GitHub notifications interactively |
| `eproject` | Open current project in Emacs |
| `eview` | Pipe content to external editor |
| `magit` | Open Magit status for the current directory |

## AI and tools

| Command | Description |
| --- | --- |
| `chat_provider` | Show or select the AI provider (`api_key`, `chatgpt_subscription`, `opencode_go`, `opencode_zen`). Changes apply immediately |
| `chat_auth` | Manage ChatGPT subscription sign-in, accounts, model catalog and logout |
| `chat_prompt` | Set AI assistant system prompt |
| `chat_model` | Show or set the AI model (`chat_model ""` clears the override). Changes apply immediately |
| `chat_reset` | Forget the carried AI chat conversation |
| `chat_status` | Show the carried AI chat conversation |
| `chat_task` | Start, inspect, approve, deny or cancel one background AI task. See [the walkthrough](ai-tasks.md) |
| `skill` | List, review and manage the skills the AI chat runtime reads |
| `mcp` | Manage MCP servers (status, connect, disconnect) |
| `ai-commit` / `aic` | Generate commit message using AI |
| `ai-watch` | Explicitly watch a command with AI and save the summary to command blocks |
| `safe-run` | Execute commands with deterministic and AI-powered safety analysis |

## Utilities

| Command | Description |
| --- | --- |
| `dashboard` | Show integrated dashboard (System, Git, GitHub) |
| `serve` | Start a static file server |
| `uuid` | Generate UUIDs |
| `dmv` | Batch file renaming |
