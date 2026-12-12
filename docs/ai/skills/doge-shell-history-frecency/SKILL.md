---
name: doge-shell-history-frecency
description: Use for doge-shell history, command timing, frecency, z ranking, 履歴, コマンド計測, frecency, or ranking work.
---

# Doge Shell History Frecency

- Under `dsh/src/history/`, use `command_history.rs` for commands, `picker/` for selection and `frecency_history.rs` for ranking integration. Scoring/storage live in `dsh-frecency/src/`. Timing starts in `dsh/src/command_timing.rs`, commands in `dsh-builtin/src/` (`command_timing.rs`, `blocks.rs`, `z.rs`).
- Command history stores one row per distinct command string (UNIQUE index in `dsh/src/db.rs`), so anything walking "the previous N commands" — the Ctrl-R picker, `Alt+.` (`dsh/src/repl/last_arg.rs`) — walks distinct commands, not executions. Say so in user-facing docs rather than implying otherwise.
- The optional `command_events` ledger is append-only and separate from aggregate history. Keep `(pref-command-ledger "off")` as the default; `off` and `metadata` must not inspect or store output, while `output` requires explicit opt-in, secret redaction, size and retention limits. Apply persistent filters before the result limit. Atuin integration must stay a non-blocking optional adapter.
- `OutputHistory` is a different store and is newest-first; see [terminal.md](../doge-shell-repo/references/invariants/terminal.md).
- Test the affected history module (e.g. `-p doge-shell --lib history::`), scoring in `dsh-frecency` or the changed command in `dsh-builtin`. For ranking changes check ordering with ties.
