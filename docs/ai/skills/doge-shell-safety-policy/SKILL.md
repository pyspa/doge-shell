---
name: doge-shell-safety-policy
description: Use for doge-shell safety, guard, safe_run, command policy, approval, 安全確認, ガード, コマンドポリシー, or 実行制御 work.
---

# Doge Shell Safety Policy

- Trace shell authorization from `dsh/src/shell/authorize.rs` into `dsh/src/safety/`. For agent policy follow `AgentCommandPolicy` from `dsh-builtin/src/shell_capabilities.rs` to `dsh/src/proxy/agent_policy.rs`. Builtin and tool entry points are `dsh-builtin/src/safe_run.rs` and `dsh-builtin/src/chatgpt/tool/execute.rs`.
- Read [../doge-shell-repo/references/ai-architecture.md](../doge-shell-repo/references/ai-architecture.md) for where the safety gate applies to the AI features and how the three allowlists differ; implementation invariants are in [../doge-shell-repo/references/invariants/safety.md](../doge-shell-repo/references/invariants/safety.md).
- `SafetyLevel` and the shared command classifiers live in `dsh-types/src/safety_policy.rs`; the single source for the current level is `policy_state.safety_level`, not the `SAFETY_LEVEL` variable.
- Every agent confirmation goes through `confirm_agent_action` in `dsh-builtin/src/chatgpt/tool/safety_gates.rs`, which offers Allow / AllowAlways / Deny. Do not add a `ShellProxy::confirm_action` call to a chat tool - the bool cannot say "always".
- An "always" answer is stored in `policy_state.agent_session_allowlist` and matched exactly, keyed by prefix: a bare command line, `mcp:<function_name>:<args>`, `write:<path>`, `sensitive:<action>:<path>`, `delete:<path>`, `hook:<id>:<subject>`. Never write one into `execute_allowlist`, which is the operator's configuration.
- Do not put "Proceed?" in a confirmation message; `dsh/src/repl/confirmation.rs` appends the question.
- `loose` passes commands, MCP calls and sensitive reads. It does **not** skip file writes or skill scripts - those confirm at every level.
- Keep policy and execution changes separated unless the task requires both.
- Cover both allowed and denied cases in the affected layer: `doge-shell` (e.g. `--lib safety::`), `dsh-builtin` for tool execution, `dsh-types` for classifiers.
