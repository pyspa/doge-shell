---
name: doge-shell-command-palette-ai
description: Use for doge-shell command palette, AI actions, diagnose, explain, suggest, argument_explainer, command_palette, ai_features, or コマンドパレット work.
---

# Doge Shell Command Palette AI

- Trace the affected action from `dsh/src/command_palette/actions/` or `dsh/src/repl/repl_ai.rs` to `dsh/src/ai_features/`. Argument hints use `dsh/src/argument_explainer.rs`, deterministic fixes use `dsh-types/src/quick_fix.rs`.
- Read [../doge-shell-repo/references/ai-architecture.md](../doge-shell-repo/references/ai-architecture.md) first: it points to `docs/design/ai/`, the canonical policy for the AI features, including what must not be reimplemented.
- Failed-command repair must ask the deterministic, side-effect-free `QuickFixProvider` first and use AI only when it returns no candidates. A fix may replace input but must never execute itself. Port extraction accepts only explicit `:PORT` or `port PORT` diagnostics so unrelated version, PID, and errno numbers cannot produce kill suggestions.
- Keep chatgpt / MCP tool work in `$doge-shell-chat-tools`; this skill is for shell-side palette and AI action flows.
- An action that changes directory must call `ShellProxy::changepwd`, never `std::env::set_current_dir` — see [environment.md](../doge-shell-repo/references/invariants/environment.md).
- Palette and picker actions own the screen; they run through `ReplControlFlow::RunInteractive`, which pauses raw mode and the status line for them.
- Test the changed action in `doge-shell` (e.g. `--lib ai_features::` or `--lib argument_explainer::`). Cover changed shared types in `dsh-types` and client/config in `dsh-openai`.
