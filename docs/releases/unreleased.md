# Unreleased

Notes for the next library snapshot. Rename this file to the tag when releasing.

What changed for consumers:

- **`get_preview_context` reports the lines that are on screen.**
  `visible_start_line` / `visible_end_line` used to carry the editor's render
  range, which includes some twenty off-screen lines, and did not change on a
  small scroll. The fix is in the editor bundle shipped by
  `dozer-panel-preview`; the wire shape is unchanged.
