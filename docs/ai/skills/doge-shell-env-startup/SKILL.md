---
name: doge-shell-env-startup
description: Use for doge-shell environment, startup, direnv, project context, path activation, 環境変数, 起動処理, プロジェクトコンテキスト, or path work.
---

# Doge Shell Env Startup

- For startup trace `run_shell` in `dsh/src/run_modes.rs`. Under `dsh/src/environment/` use `variables.rs` for lookup/export and `paths.rs` for PATH. Activation starts in `dsh/src/direnv.rs` or `dsh-builtin/src/project_context.rs`.
- `Environment` now also owns `keybindings` (config, rolled back on config.lisp failure), plus `dir_stack` and `cron_health` (a status-line cache refreshed by the cron runner; runtime state, deliberately *not* rolled back). Read [environment.md](../doge-shell-repo/references/invariants/environment.md) before adding a field or changing `changepwd`.
- `config.lisp` runs before `Repl::new`, so anything registrable from config must live on `Environment`, not on `Repl`.
- Start with the affected module (e.g. `-p doge-shell --lib environment::` or `-p dsh-builtin --lib project_context::`). Exercise startup through the shell if ordering changes.
