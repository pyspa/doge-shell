# Contributing to doge-shell

[← README](README.md)

Fork the repository, create a feature branch, and add tests for the behavior
you change. Run `doctor validate` in dogesh to see suggested checks for your
current Git changes. Support both Linux and macOS.

## Find the right crate

| Directory | Responsibility | Focused check |
| --- | --- | --- |
| [dsh](dsh/) | Shell binary, parser, prompt, REPL, completion and execution | `cargo test -p doge-shell` |
| [dsh-builtin](dsh-builtin/) | Built-ins, chat, MCP, tasks and runtime skills | `cargo test -p dsh-builtin` |
| [dsh-frecency](dsh-frecency/) | Frequency and recency scoring | `cargo test -p dsh-frecency` |
| [dsh-types](dsh-types/) | Shared types | `cargo test -p dsh-types` |
| [dsh-openai](dsh-openai/) | AI client | `cargo test -p dsh-openai` |
| [completions](completions/) | Command definitions embedded in dogesh | `cargo test -p doge-shell --lib completion::json_loader` |

## Before opening a pull request

- Run the [checks for your changes](docs/ai/skills/doge-shell-repo/references/test-scope.md).
  Use `./scripts/check.sh` for the full workspace.
- Run `python3 scripts/check-project-consistency.py` after editing workspace
  manifests, the README, or the license.
- Run `scripts/check-ai-guidance.sh` after changing `AGENTS.md`, `CLAUDE.md`,
  `docs/ai/`, `.claude/`, or runtime skill installation guidance. Check installed
  copies with `scripts/install-runtime-skills.sh --check-installed --target codex --profile codex-core`.

Commit the changes, push your branch, and open a pull request describing the
behavior and the checks you ran.
