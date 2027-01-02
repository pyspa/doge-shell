---
name: doge-shell-repo
description: Find the right skill, crate and guidance for doge-shell development (開発・ガイド整備).
---

# Doge Shell Repo

- Follow `AGENTS.md`. Reuse an existing route. For automation use `scripts/agent-context.py --json` with topic or paths and read `routes[].skills[].path`.
- For `ai-guidance`, use [agent-efficiency.md](references/agent-efficiency.md). For `repo-general` or an unavailable router, search [task-map.md](references/task-map.md) for the feature.
- When blocked, look up only the missing detail: [read boundaries](references/read-boundaries.md) for large searches, [module owners](references/module-map.md), [Cargo packages](references/package-map.md), [debug and AI settings](references/env-vars.md).
- Before changing shared state, find its entry in [invariants.md](references/invariants.md). See [platform support](references/platform-support.md) for OS differences and [AI architecture](references/ai-architecture.md) for product AI.
- Choose checks from [test-scope.md](references/test-scope.md).
