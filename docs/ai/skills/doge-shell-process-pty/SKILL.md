---
name: doge-shell-process-pty
description: Use for doge-shell PTY allocation, raw terminal mode, terminal input proxy, stdout/stderr or ANSI rendering, foreground terminal ownership, and stopped FullProxy resume.
---

# Doge Shell Process PTY

- Under `dsh/src/process/`, use `job_pty.rs` for setup/resume, `pty.rs` for allocation, `io.rs` for output and `child_exec.rs` for the raw post-fork child. Terminal control lives in `dsh/src/terminal/`.
- `fork()` child では raw syscall（`setpgid`/`setsid`/`sigaction`/`dup2`/`close`/`ioctl`/`execve`/`_exit`）以外を実行しない。`tracing`・`anyhow`・確保・lock・`std::process::exit` は親側（exec-error pipe の診断整形）へ。Rust を実行する子は `posix_spawn` + fresh `dogesh` helper のみ。
- Background builtin policy は `BUILTIN_COMMAND` の `BuiltinSpec.background_mode` が authoritative。`BackgroundBuiltinMode` 型/accessor/test は `dsh-builtin/src/background.rs`。Session-bound builtin は明示拒否し、fork へ戻さない。
- Capture/EOF harness tests hold `common::serial_guard()` across the child lifetime: concurrent spawns can inherit writers between macOS `pipe` and CLOEXEC setup, invalidating split-EOF assertions.
- Keep display-only fixes at the PTY/stdout boundary unless the task proves captured output or command execution semantics are involved.
- Cron jobs do **not** go through this path: `dsh/src/cron/exec.rs` spawns a detached `sh -c` child with stdin on `/dev/null` and its own process group, with no PTY and no `Job`. `Shell` is `!Send`, so a claimed run executes in its own `dogesh -c "cron run-job <uuid>"` child (`dsh/src/cron/run_job.rs`). See [../doge-shell-repo/references/invariants/cron.md](../doge-shell-repo/references/invariants/cron.md).
- A foreground child must not inherit terminal state the shell set up for itself (raw mode, the status line's scroll region). Pause it for the whole lifetime of the child, not just up to the spawn.
- A stopped FullProxy job keeps PTY/output ownership but no terminal input proxy (`pty`/`pty_mode`/`pty_output_task` stay, `pty_input_task` is `None`). `fg` resume recreates exactly one input proxy on the existing PTY session.
- Terminal raw mode is scoped to each active FullProxy foreground interval (`ForegroundPtyRawModeGuard`, reused for resume; no independent mechanism).
- `OutputMonitor`/`PtyMonitor` captured-output authority is raw bytes; only `SharedOutputObserver`/`OutputHistory` take a lossy UTF-8 text projection.
- For lifecycle/status/ownership semantics beyond PTY ownership (wait, `wait -n`/`-p`, `$!`, `fg`/`bg` lifecycle, pipeline final status, ECHILD, process substitution ownership, no-command pipelines, reexec), switch to [doge-shell-execution-semantics](../doge-shell-execution-semantics/SKILL.md).
- Start with the affected module (e.g. `-p doge-shell --lib process::job_pty`). Exercise the PTY path and apply the process checks in [test-scope.md](../doge-shell-repo/references/test-scope.md).
