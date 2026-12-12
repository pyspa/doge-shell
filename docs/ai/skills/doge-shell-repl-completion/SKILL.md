---
name: doge-shell-repl-completion
description: Use for doge-shell completion, ghost text, suggestion, skim, fuzzy, TAB, 補完, 候補, サジェスト, or ゴーストテキスト behavior. Narrows reads to repl and completion code and keeps validation inside the doge-shell package.
---

# Doge Shell REPL Completion

- 補完エンジンではなく `completions/*.json` の定義や dynamic provider を足す作業なら [../doge-shell-completion-spec/SKILL.md](../doge-shell-completion-spec/SKILL.md) に切り替える。
- Trace input via `dsh/src/repl/input_analysis.rs`, Tab via `dsh/src/repl/completion/`, candidates via `dsh/src/completion/integrated/` and suggestions via `dsh/src/repl/suggestion_manager.rs`. Keep prediction, ghost text and candidate collection separate.
- Read the relevant section of [completion.md](../doge-shell-repo/references/invariants/completion.md). Use [platform-support.md](../doge-shell-repo/references/platform-support.md) for user lookup, OS-specific sources or external command differences.
- Keep normal and cached-only collection on one dispatch path with `CachePolicy`. For registration follow the [provider guide](../doge-shell-completion-spec/references/add-dynamic-provider.md) to distinguish table-driven and family dispatch.
- Key dispatch is a separate concern: user bindings resolve in `dsh/src/repl/keybind/` before `determine_key_action`, and the insert keys (`Alt+.`, snippet, `{{placeholder}}` stops) are in `dsh/src/repl/key_handlers/input_shortcuts.rs`. Read [terminal.md](../doge-shell-repo/references/invariants/terminal.md) before changing how a key is consumed.
- The inline grid draws at the bottom of the screen, so anything that reuses it must pause the status line first (`StatusLinePause`).
- Run the regression for the affected candidate, ranking, or key handler. Use [test-scope.md](../doge-shell-repo/references/test-scope.md) for package and terminal validation.
- If package-level tests fail only from macOS sandbox child-`dogesh` tracing initialization and the edit is library-scoped, run the affected `-p doge-shell --lib <filter>` tests if still unverified and report the environment-dependent failure.
