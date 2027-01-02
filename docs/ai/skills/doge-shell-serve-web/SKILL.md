---
name: doge-shell-serve-web
description: Use for doge-shell serve, static files, HTTP handlers, CORS, scanner, path validation, or web serving work.
---

# Doge Shell Serve Web

- Under `dsh-builtin/src/serve/`, start with `server.rs` for setup, `handlers.rs` for responses, `root.rs` for filesystem access or `scanner.rs` for discovery.
- `dsh-builtin/src/mcp.rs` is the MCP *client* manager and belongs to [doge-shell-chat-tools](../doge-shell-chat-tools/SKILL.md).
- Read [references/checklist.md](references/checklist.md) before changing request routing, filesystem access, or response shape.
- Keep web serving changes in `dsh-builtin/src/serve/` unless shared types or command wiring prove involved.
- Start with `-p dsh-builtin --lib serve::` including `router_tests` for HTTP behavior. Cover changed shared types in `dsh-types`.
