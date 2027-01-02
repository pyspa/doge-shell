---
name: doge-shell-notebook-markdown
description: Use for doge-shell notebook, markdown rendering, output history, tm/out display, notebook_play, or terminal markdown work.
---

# Doge Shell Notebook Markdown

- Under `dsh-builtin/src/`, start with `notebook_play.rs` for play, `runbook.rs` for runbooks, `out.rs` or `tm.rs` for display and `markdown/` for rendering.
- Read [references/checklist.md](references/checklist.md) before changing rendered output or notebook block parsing.
- Keep formatting local to display code. For output selection see the newest-first rule in [terminal.md](../doge-shell-repo/references/invariants/terminal.md).
- Test the affected command (e.g. `-p dsh-builtin --lib notebook_play::`). For data changes cover `dsh-types/src/notebook.rs` or `dsh-types/src/output_history.rs` in `dsh-types`.
