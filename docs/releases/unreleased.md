# Unreleased

Notes for the next library snapshot. Rename this file to the tag when releasing.

What changed for consumers:

- **`dozer-mcp serve` now rejects arguments it does not know (exit code 2).**
  Extra arguments after `serve` used to be ignored silently. `serve` accepts
  only `--profile helper|full` (default `full`); a misspelt flag or an unknown
  profile prints the usage line and exits with 2 instead of falling back to
  `full`. The configs written by `install` pass only `serve`, so they are not
  affected; a hand-written MCP config (including a Digger one) that appends
  other arguments must drop them. The usage line now ends with
  `[--profile helper|full]`.
- **New `--profile helper`.** Serves only `locate_in_file` and
  `apply_precise_edit`, in-process, with no session, no dozerd and no GUI. The
  project root is the nearest ancestor of the working directory that has a
  `.git`, else the directory itself. `apply_precise_edit` returns
  `history_id: null` (no edit history is recorded). `full` is unchanged.
- **New crates `dozer-capability` and `dozer-file-edit`.** The locate/edit core
  moved out of `dozerd` (`dozerd::file_mutation` re-exports it, so call sites are
  unchanged). `McpFeatures` and `run_main` keep their signatures; no `dozer-core`
  `Request`/`Reply` variants were added.
