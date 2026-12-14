# Unreleased

Notes for the next library snapshot. Rename this file to the tag when releasing.

What changed for consumers:

- **`browser_targets` says why there are no pages yet.** The browser engine
  starts when the browser panel is first on screen. Before that the tool failed
  with `CEF runtime is not initialized`, which reads as a broken browser. It
  still fails with `provider_unavailable`, but now asks for the browser panel to
  be opened; an engine that failed to start gives its reason.
