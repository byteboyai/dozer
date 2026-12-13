# Unreleased

Notes for the next library snapshot. Rename this file to the tag when releasing.

What changed for consumers:

- **`dozer-mcp serve` now rejects arguments it does not know (exit code 2).**
  Extra arguments after `serve` used to be ignored silently. `serve` accepts
  only `--profile helper|daemon|full` (default `full`); a misspelt flag or an
  unknown profile prints the usage line and exits with 2 instead of falling
  back to `full`. The configs written by `install` pass only `serve`, so they
  are not affected; a hand-written MCP config (including a Digger one) that
  appends other arguments must drop them. The usage line now ends with
  `[--profile helper|daemon|full]`.
- **New `--profile helper`.** Serves only `locate_in_file` and
  `apply_precise_edit`, in-process, with no session, no dozerd and no GUI. The
  project root is the nearest ancestor of the working directory that has a
  `.git`, else the directory itself. `apply_precise_edit` returns
  `history_id: null` (no edit history is recorded). `full` is unchanged.
- **New `--profile daemon`.** Serves L1 + L2: the two in-process file tools
  plus the todo (4) and memory (3) tools over dozerd, and
  `submit_session_summary` only when a session env var is present. Without
  `DOZER_SESSION_ID` the project is resolved from the working directory alone
  (never from a Dozer session that happens to share the directory); a working
  directory outside every registered project is an error naming the directory.
  `tools/list` succeeds when dozerd is down; calling an L2 tool then says
  `dozerd 未运行` and never starts it. `full` and `helper` are unchanged.
- **Memory written by an agent outside Dozer is attributed to `external`.**
  In the `daemon` profile without a session env var, `write_memory` stores
  `created_by`/`updated_by` as `"external"` instead of borrowing the agent
  label of a live session in the same directory. The wire shape is unchanged
  (`actor` was already a free string).
- **New crates `dozer-capability` and `dozer-file-edit`.** The locate/edit core
  moved out of `dozerd` (`dozerd::file_mutation` re-exports it, so call sites are
  unchanged). `McpFeatures` and `run_main` keep their signatures; no `dozer-core`
  `Request`/`Reply` variants were added.
- **Error text change in every profile:** when dozerd cannot be reached
  (socket missing or refused), tools that resolve the project now answer
  `dozerd 未运行(连接 <socket> 失败);请先启动 Dozer,dozer-mcp 不会自动拉起它`
  instead of `连接 dozerd 失败: …`. Other connection errors keep the old text.
- **`helper` and `daemon` no longer send the browser playbook** in
  `initialize`; they have no browser tools, so the instructions pointed at tools
  that do not exist. `full` is unchanged.
- **New wire variants (append-only): `Request::RunCapability`,
  `Request::TakePendingCapabilities`, `Request::ReportCapabilityResult` and
  `Reply::CapabilityResult`, `Reply::PendingCapabilities`.** They carry a
  generic capability request: an opaque JSON `args`, a capability name, a
  deadline and `concurrency` / `mutating` flags. `PROTOCOL_VERSION` is
  unchanged. Digger pins this library: if it has an exhaustive `match` over
  `dozer_core::protocol::{Request, Reply}` without a `_` arm, it needs the new
  arms before moving to the next tag.
- **`preview_navigate` now goes through `RunCapability`.** The reply JSON is
  still the `PreviewCommandOutcome` shape (`accepted` / `not_found` / … /
  `timeout` with `request_id`). With no GUI provider the reply is the same
  `timeout` shape, now arriving in about 1.5–2 s instead of the full 2 s
  deadline.
- **Restart `dozerd` after upgrading.** A `dozerd` left running from the
  previous version does not know `RunCapability`, so `preview_navigate` fails
  with an error, and the new GUI no longer polls the old preview requests.
  Restarting it ends the live sessions, so pick the moment.
- **The GUI polls capability requests for every open project**, not only the
  one on screen (same as browser v2). A `preview_navigate` for an open but
  background project is now accepted instead of timing out; the preview shows
  the position once you switch to that project.
- **The legacy preview requests keep working.** `RunPreviewCommand`,
  `TakePendingPreviewCommands` and `ReportPreviewCommandOutcome` keep their
  exact shapes and are served by the same internal bus, so Digger's
  `PreviewBridge` (which polls the old requests) is unaffected. The daemon's
  separate `PreviewCommandBus` was deleted; every capability shares one
  bounded queue, per-project serial slots, leases and the two reapers.
- **New wire variants (append-only): `Request::QueryCapability` and
  `Request::CancelCapability`** (both `{ project_id, request_id }`, answered with
  `Reply::CapabilityResult`; an unknown id is `invalid_params` with
  `unknown capability request id`). They are the generic form of the browser
  operation query/cancel.
- **The 29 `browser_*` tools now ride `RunCapability`.** The daemon's separate
  `BrowserV2Bus` (`browser_v2_commands.rs`) was deleted; `RunBrowserV2`,
  `TakePendingBrowserV2`, `ReportBrowserV2Result`, `QueryBrowserV2` and
  `CancelBrowserV2` keep their exact shapes and are thin adapters over the same
  `CapabilityBus`, so an older GUI or client that still polls them keeps
  working. `browser_operation` / `browser_cancel` are answered by the bus
  directly (query/cancel), not by the GUI.
- **Browser results are unchanged.** Statuses, `error.class`, error texts
  (`Browser provider is offline`, `Project is not open in the browser GUI`,
  `Project is not available`, `Browser v2 request expired; observe before
  retrying`, the `unknown_after_dispatch` texts, `Operation cancelled`,
  `unknown browser operation id`) and timing are byte-identical; a
  characterization suite written against the old implementation runs unchanged.
  Screenshots/downloads (async CEF results) report through the capability wire
  too, so they no longer depend on the deleted browser bus.
- **New MCP tools `git_log_list`, `git_log_files`, `git_log_selection`** (the
  first capabilities migrated in from a panel, P5). `git_log_list` /
  `git_log_files` read history through bytegit **in the MCP process** and are
  available in every profile (helper, daemon, full); `git_log_selection` asks
  the GUI which commit the Git Log panel has selected and is `full` only. They
  never return diffs (use `git show`); author emails are not exposed.
  `tools/list` grows from 41 to 44 entries and the existing 41 are byte-identical.
- **`McpFeatures` gained a public field `git_log: bool`.** Its fields are
  public and Digger's `digger-mcp` builds the struct literally, so it must add
  `git_log: …` (or `..McpFeatures::all()`) before pinning this library version.
  `McpFeatures::all()` / `tool_names()` / `all_tool_names()` keep their shapes.
- **New crates `dozer-git-log`** (declarations + bytegit-backed history reads)
  and the `dozer-capability::CapabilityToolSpec` type for capabilities that are
  registered without a `#[tool]` macro route. No new `dozer-core`
  `Request`/`Reply` variants: `git_log_selection` rides the existing
  `RunCapability` bus.
- **The 41 original tools are now declared in their panel libraries (P6).**
  `dozer-panel-todo`, `dozer-panel-project`, `dozer-panel-conversations`,
  `dozer-panel-files` and `dozer-panel-browser` each gained a
  `capabilities` feature exposing `capabilities::SPECS` (tool name, description,
  parameter schema, policy, exec location); `dozer-mcp` keeps only the handlers
  and builds `tools/list` / `tools/call` from those declarations. The macros
  (`#[tool]` / `#[tool_router]`) are gone from `dozer-mcp`. **The wire shape is
  unchanged**: the tool list golden (44 tools) is byte-identical.
- **`ui` / `capabilities` features on the five panel libraries.** Both are on by
  default, so `dozer-app`, Digger and any consumer using the default features
  need no changes. A consumer that wrote `default-features = false` must add
  `features = ["ui"]` to keep the panel UI (or `["capabilities"]` to get only
  the agent-facing declarations). `dozer-mcp` depends on all five with
  `default-features = false, features = ["capabilities"]`; a new
  `scripts/check-mcp-deps.sh` gate keeps iced/wry/winit/wgpu/byteui/bytehost
  out of its normal dependency tree.
- **Moved parameter types are re-exported** from `dozer_mcp::server` under their
  old names (`AddTodoParams`, `BrowserV2ClickParams`, …), so existing Digger
  call sites keep compiling. `dozer_capability::NoParams` is the one shared
  no-argument parameter type.
- **The code preview now reloads a file changed on disk, and never saves over
  newer changes.** Previously `reload_document` was dropped while decoding in the
  editor page, so an external edit (an agent, `git checkout`, another editor)
  left the preview stale — and pressing ⌘S on that stale buffer silently
  overwrote the external change. Now:
  - a clean editor reloads the document in place, keeping the cursor,
    selection, scroll position and folds; unchanged text still does not
    rebuild the editor (undo history survives);
  - a buffer with unsaved edits is never replaced: it enters the existing
    conflict state (keep my changes / reload from disk);
  - saving is refused when the file changed since the page loaded it (the save
    gate now compares the mtime the page's text came from), and our own save is
    not mistaken for an external change;
  - navigation into a stale page reloads first and waits for the reload; a
    failed reload keeps the old text, shows a toast, and is not retried until
    the file changes again (navigation is never held for it). Removing the open
    file also shows a toast;
  - scroll position is read from the actual first visible line, not the
    editor's render range (which crept upwards on every restore).
  Consumers that embed `PreviewPane` should drain `PreviewPane::take_outbox()`
  into their own toasts, next to the other panels' outboxes.
  The editor bundle is rebuilt and lives with the library
  (`dozer-panel-preview/assets/editor/`), so re-pinning the library tag ships
  the fix. `EditorEvent` gains a `reload_refused` variant (append-only; Digger
  does not match on it exhaustively), and the editor's locale imports now point
  at `dozer-panel-preview/locales` (the pre-move path no longer existed, so a
  clean bundle build was not possible).
- **Waiting for the GUI no longer occupies a daemon work slot.** `RunCapability`
  and `RunPreviewCommand` release the slot while they wait, as `RunBrowserV2`
  already did. Before this, 16 concurrent calls left the GUI unable to poll or
  report, and they all failed as `provider offline` while it was running.
- **Preview navigation waits for the page.** Reveal/select/highlight are held
  until the editor page has loaded its document, so they are no longer lost when
  switching projects rebuilds the pages. Consumers of `dozer-panel-preview`
  (Digger) should call `PreviewPane::forget_editor_hosts` after destroying
  webviews.
- **The preview now jumps to the range `apply_precise_edit` changed.** The
  follow-up select/highlight carried the project-relative path, which matched no
  preview tab, so nothing was revealed.
