# Unreleased

Notes for the next library snapshot. Rename this file to the tag when releasing.

## Doubao CLI (launch and display only)

- **Required.** `dozer-model::AgentKind` gains `Doubao` (wire and stored name `"doubao"`). Code that matches `AgentKind` without a wildcard must add the arm. Digger has two such matches, both in `crates/desktop/src/adapters/agent_hooks.rs`.
- Older `dozerd` and `dozer-mcp` binaries cannot decode `"doubao"`. **Upgrade them together with the app and restart `dozerd`.**
- Doubao sessions can be started from the agent picker and are grouped under their own name.
- Not supported yet: Dozer's MCP tools (todo, memory) inside a Doubao session, status updates (the dot stays idle), conversation history and usage, summary on close, task dispatch and group chat. No user-configurable MCP or hook file was found for the CLI (2.40); this has not been confirmed with the vendor.
