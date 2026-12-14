# Unreleased

Notes for the next library snapshot. Rename this file to the tag when releasing.

## Todo attribution

- `dozer-model::TodoInfo` gains two `Option<String>` fields: `created_by` and `updated_by` (both `#[serde(default, skip_serializing_if = "Option::is_none")]`). Consumers that build `TodoInfo` with a struct literal must add `created_by: None, updated_by: None` (Digger has two such sites). The existing JSON wire shape is unchanged when both are `None`.
- Todo write requests (`AddTodo`, `ToggleTodo`, `EditTodoText`, `SetTodoStatus`) accept an optional `actor` (absent = unknown); responses carry the two attribution fields.
- `dozer-client` adds `add_todo_as` / `toggle_todo_as` / `edit_todo_text_as` / `set_todo_status_as`; the existing methods and `TodoService` keep their signatures.
- The `todos` table gains nullable `created_by` / `updated_by` columns, added automatically on startup for existing databases. **Restart `dozerd` after upgrading** so the migration runs and todo writes record attribution.
- The Todo card shows a small attribution line only when the creator or last editor is an agent or `external`.
