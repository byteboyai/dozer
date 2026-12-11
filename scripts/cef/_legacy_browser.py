"""The v1 ``browser_use`` call shapes, translated onto the surviving ``browser_*`` tools.

Dozer's MCP surface no longer has ``browser_use``: tab management and history are
``browser_tab_new`` / ``browser_tab_activate`` / ``browser_tab_close`` /
``browser_back`` / ``browser_forward`` / ``browser_reload``, navigation is
``browser_navigate``, reading is ``browser_observe`` and input is
``browser_click`` / ``fill`` / ``scroll``.

The CEF acceptance scripts were written against ``browser_use``, and their checks are
about the page (a tab kept its scroll position, a popup opened a tab, history moved),
not about the wire. This adapter keeps those call shapes — and the v1 result shapes
they assert on (``status: dispatched``, integer tab ids) — while every call goes
through the v2 tools. It exists only for the scripts: nothing in the product uses it.

``mcp`` is any object with the harness ``tool(name, args, timeout)`` signature; the
return value has the same shape as ``mcp.tool`` so a call site can keep using
``.get("structured")``.
"""

import time

# A fresh tab has no engine target until the panel syncs it (one frame), and a tab
# being switched to may still be waiting for one; poll rather than fail the run.
_TARGET_WAIT_S = 10.0


def _reply(structured, is_error=False):
    return {"structured": structured, "content": [], "is_error": is_error or None}


def _structured(mcp, tool, args=None, timeout=120):
    return mcp.tool(tool, args or {}, timeout).get("structured") or {}


def _tabs(mcp, timeout=30):
    return _structured(mcp, "browser_targets", {}, timeout).get("tabs") or []


def _tab_number(tab):
    """`tab-7` -> 7. The v1 wire used bare integers for tab ids."""
    return int(str(tab["tab_id"]).rsplit("-", 1)[-1])


def _tab_of(tabs, tab_id):
    return next((tab for tab in tabs if _tab_number(tab) == tab_id), None)


def _target_for(mcp, tab_id, timeout=_TARGET_WAIT_S):
    """`{target_id, generation}` for a panel tab, or None when it has no page yet."""
    deadline = time.time() + timeout
    while True:
        tab = _tab_of(_tabs(mcp), tab_id)
        if tab and tab.get("target"):
            target = tab["target"]
            return {"target_id": target["target_id"], "generation": target["generation"]}
        if time.time() >= deadline:
            return None
        time.sleep(0.2)


def _failure(out):
    """The v2 error as a v1 `{code, message}`, or None when the call succeeded."""
    error = out.get("error")
    if not error:
        return None
    return {
        "code": error.get("class") or "internal",
        "message": error.get("message") or "",
    }


def _v1_error(failure):
    return _reply({"error": failure}, is_error=True)


def _dispatched(tab_id, **extra):
    body = {"tab_id": tab_id, "status": "dispatched"}
    body.update(extra)
    return _reply(body)


def browser_use(mcp, args=None, timeout=120):
    """Run one v1-shaped call through the v2 tools; returns an ``mcp.tool``-shaped dict."""
    args = args or {}
    action = args.get("action") or {}
    kind = action.get("kind")
    tab_id = args.get("tab_id")

    if kind == "list_tabs":
        tabs = _tabs(mcp, timeout)
        return _reply(
            {
                "tabs": [
                    {
                        "tab_id": _tab_number(tab),
                        "url": tab.get("url", ""),
                        "title": tab.get("title", ""),
                        "active": bool(tab.get("active")),
                        "target": tab.get("target"),
                    }
                    for tab in tabs
                ]
            }
        )

    if kind == "open_tab":
        before = {_tab_number(tab) for tab in _tabs(mcp, timeout)}
        out = _structured(mcp, "browser_tab_new", {"url": action.get("url", "")}, timeout)
        failure = _failure(out)
        if failure:
            return _v1_error(failure)
        # The new tab gets its id from the panel list, which the next sync fills in.
        deadline = time.time() + _TARGET_WAIT_S
        while time.time() < deadline:
            fresh = [tab for tab in _tabs(mcp, timeout) if _tab_number(tab) not in before]
            if fresh:
                return _dispatched(_tab_number(fresh[0]))
            time.sleep(0.2)
        # Opened in a project that is not on screen: the tab exists, the id does not
        # (yet). Say so instead of inventing one.
        return _reply({"tab_id": None, "status": "dispatched"})

    if kind in ("select_tab", "close_tab"):
        if tab_id is None:
            return _v1_error({"code": "invalid_params", "message": "tab_id is required"})
        tool = "browser_tab_activate" if kind == "select_tab" else "browser_tab_close"
        # The v2 wire requires the tab's own target on both actions.
        target = _target_for(mcp, tab_id)
        if target is None:
            return _v1_error(
                {
                    "code": "tab_not_found",
                    "message": f"tab {tab_id} has no live page in this project",
                }
            )
        out = _structured(mcp, tool, {"tab_id": f"tab-{tab_id}"}, timeout)
        failure = _failure(out)
        return _v1_error(failure) if failure else _dispatched(tab_id)

    if kind == "navigate":
        target = _target_for(mcp, tab_id) if tab_id is not None else _active_target(mcp)
        if target is None:
            return _v1_error(
                {"code": "tab_not_found", "message": f"tab {tab_id} has no live page"}
            )
        out = _structured(
            mcp,
            "browser_navigate",
            {"url": action.get("url", ""), **target},
            timeout,
        )
        failure = _failure(out)
        return _v1_error(failure) if failure else _dispatched(tab_id)

    if kind in ("back", "forward", "reload"):
        target = _target_for(mcp, tab_id) if tab_id is not None else _active_target(mcp)
        if target is None:
            return _v1_error(
                {"code": "tab_not_found", "message": f"tab {tab_id} has no live page"}
            )
        out = _structured(mcp, f"browser_{kind}", dict(target), timeout)
        failure = _failure(out)
        return _v1_error(failure) if failure else _dispatched(tab_id)

    if kind in ("observe", "observe_v2"):
        target = _target_for(mcp, tab_id) if tab_id is not None else _active_target(mcp)
        if target is None:
            return _v1_error(
                {"code": "browser_unavailable", "message": "No live page for this tab"}
            )
        out = _structured(mcp, "browser_observe", dict(target), timeout)
        failure = _failure(out)
        if failure:
            return _v1_error(failure)
        observation = out.get("observation") or {}
        excerpt = observation.get("text") or {}
        elements = [
            {
                "selector": None,
                "tag": element.get("tag"),
                "role": element.get("role"),
                "name": element.get("name"),
                "disabled": not element.get("enabled", True),
                "visible": element.get("visible", True),
                "element": element.get("element"),
            }
            for element in observation.get("elements") or []
        ]
        body = {
            "tab_id": tab_id,
            "url": observation.get("url", ""),
            "title": observation.get("title", ""),
            "document_id": observation.get("document_id"),
            "text": excerpt.get("text", ""),
            "elements": elements,
            "truncated": bool(excerpt.get("truncated")) or bool(observation.get("truncated")),
            "viewport": observation.get("viewport") or {},
            "frames": len(observation.get("frames") or []),
        }
        if kind == "observe_v2":
            body["observation"] = observation
        return _reply(body)

    if kind in ("click", "fill", "scroll"):
        target = _target_for(mcp, tab_id) if tab_id is not None else _active_target(mcp)
        if target is None:
            return _v1_error(
                {"code": "browser_unavailable", "message": "No live page for this tab"}
            )
        if kind == "click":
            payload = {"css": action.get("selector", ""), **target}
            tool = "browser_click"
        elif kind == "fill":
            payload = {"css": action.get("selector", ""), "text": action.get("text", ""), **target}
            tool = "browser_fill"
        else:
            payload = {"x": action.get("x", 0), "y": action.get("y", 0), **target}
            tool = "browser_scroll"
        out = _structured(mcp, tool, payload, timeout)
        failure = _failure(out)
        return _v1_error(failure) if failure else _dispatched(tab_id)

    return _v1_error({"code": "unsupported_action", "message": f"unsupported action {kind}"})


def _active_target(mcp, timeout=30):
    tabs = _tabs(mcp, timeout)
    active = next((tab for tab in tabs if tab.get("active")), tabs[0] if tabs else None)
    if not active or not active.get("target"):
        return None
    target = active["target"]
    return {"target_id": target["target_id"], "generation": target["generation"]}


def structured(mcp, args=None, timeout=120):
    """`browser_use(...)`'s structured body (or `{}`), for call sites that only read the body."""
    return browser_use(mcp, args, timeout).get("structured") or {}
