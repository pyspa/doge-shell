---
name: doge-shell-chat-tools
description: Use for doge-shell `!` chat, chatgpt, MCP client, chat tool, runtime skill, AI chat hooks, OpenAI client, チャット, ツール, or スキル work. Narrows reads to builtin chat/MCP code and the OpenAI client crate.
---

# Doge Shell Chat Tools

- Under `dsh-builtin/src/chatgpt/`, start with `prompt.rs` for prompt assembly, `session/` for session state, or the specific handler in `tool/`. For MCP client state see `dsh-builtin/src/mcp.rs`, protocol types `dsh-types/src/mcp.rs`, provider client `dsh-openai/src/`.
- Use [AI architecture](../doge-shell-repo/references/ai-architecture.md) to find the product policy. For `serve` use [serve-web](../doge-shell-serve-web/SKILL.md), for `doctor` use [builtin-commands](../doge-shell-builtin-commands/SKILL.md).
- Skills live in `dsh-builtin/src/chatgpt/skills/` (loading, usage counters) and `dsh-builtin/src/chatgpt/tool/skill.rs` (the `skill_manage` tool); AI chat hooks live in `dsh-builtin/src/chatgpt/hooks/`.
- Start with the changed module in `dsh-builtin` (e.g. `--lib chatgpt::skills` or `--lib mcp::`). Cover changed client and protocol contracts in `dsh-openai` and `dsh-types` respectively.
