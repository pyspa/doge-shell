---
name: doge-shell-review
description: Use for independent review and re-review of every doge-shell change, including documentation and small fixes (レビュー・再レビュー). Inspect the diff and validation without editing.
---

# Doge Shell Review

1. Review read-only in a fresh session without the implementer's conversation. Follow the completion rules in [AGENTS.md](../../../../AGENTS.md).
2. Inspect the original task, full in-scope diff and validation results. Use `python3 scripts/agent-review-context.py --json --prompt "<original task>"` for uncommitted changes, including staged and new files. Include any committed part of the task separately.
3. Read only the routed Skills and references needed for changed paths.
4. Check correctness, relevant invariants, resource lifecycle, portability and validation gaps. On re-review, verify the disposition of prior findings and check the updated diff for regressions.
5. Do not report stylistic preferences as defects.
6. Return concrete findings ordered by severity using `docs/ai/evals/schemas/review-result.schema.json`.
7. For a clean review, return `{"verdict":"clean","findings":[]}`.
