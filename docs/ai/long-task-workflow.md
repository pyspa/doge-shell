# Long-running AI development

Use `python3 scripts/agent-task.py init --goal "..." --risk high` only for multi-crate work, at least three milestones, execution architecture changes, long debugging, multiple context windows, or coordinated agents. Fill **Done when** and **Hard constraints**, then run `python3 scripts/agent-task.py validate`. Keep **Current state** near ten bullets; update **Decisions** only when a decision changes and remove resolved **Blockers**. `status` is a short summary; `clear` deletes only when explicitly called. The copy lives in ignored `.agent/TASK.md`.

If Codex Goals are available, use Goal for the completion condition and TASK.md for portable repository-local state. Avoid maintaining two detailed plans. Follow the independent review and completion rules in [AGENTS.md](../../AGENTS.md) for every change. Carry open findings and the latest validation results forward in TASK.md when handing off work.

Herdr panes can host an implementer and read-only reviewer (Herdr CLI commands `pane split`, `agent start`, `agent prompt --wait`, `agent read`; these are not dogesh builtins — dogesh's own `agent` builtin was removed). An `idle` or `done` pane only means the agent can accept input; tests and review findings determine correctness. Do not run two implementers in the same worktree.
