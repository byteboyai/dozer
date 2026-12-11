#!/usr/bin/env python3
"""Real-bundle acceptance for CefBackend::clear_scope_storage (P1 Task 4, host side only).

Two projects with separate CEF profiles in one isolated DOZER_STATE_DIR/HOME
(--use-mock-keychain, loopback fixture):
  session 1 (project 2 active): store cookie + localStorage + IndexedDB = B, quit.
  session 2 (project 1 active): store A; bump a server-side counter through a ref; start a long
      `browser_v2_wait`; trigger the clear of project 1 through DOZER_CEF_AUTOTEST_CLEAR_FILE
      (the panel button of P1 Task 5 will call the same function). Asserts:
        - the in-flight wait FAILS promptly (not completed, not a 40 s timeout);
        - a ref from before the clear cannot act (counter unchanged);
        - after the clear the protected page is logged out and localStorage/IndexedDB/cookie are empty.
  session 3 (project 2 active): everything of project 2 is untouched (B).

Requires the caller to hold /private/tmp/dozer-cef-gui.lock. Usage:
  run-clear-scope-acceptance.py "<bundle.app>" [--out results.json]
"""

import argparse
import json
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _gui_harness as h  # noqa: E402
import _legacy_browser as legacy_browser  # noqa: E402

RESULTS = []
HITS = {"n": 0}

STORE = """<!doctype html><title>store</title><body><p id=s>STORING</p><script>
const v = new URLSearchParams(location.search).get('v');
localStorage.setItem('k', v);
document.cookie = 'sid=' + v + '; Max-Age=86400; path=/';
const r = indexedDB.open('db', 1);
r.onupgradeneeded = e => e.target.result.createObjectStore('kv');
r.onsuccess = e => {
  const tx = e.target.result.transaction('kv', 'readwrite');
  tx.objectStore('kv').put(v, 'x');
  tx.oncomplete = () => { document.getElementById('s').textContent = 'STORED-' + v; };
};
</script></body>"""

READ = """<!doctype html><title>read</title><body><p id=o>READING</p>
<button id=b onclick="fetch('/hit')">bump</button><script>
const out = (idb) => {
  document.getElementById('o').textContent = 'READ cookie=' + document.cookie +
    '|ls=' + (localStorage.getItem('k') || 'none') + '|idb=' + idb;
};
const r = indexedDB.open('db', 1);
r.onupgradeneeded = e => e.target.result.createObjectStore('kv');
r.onsuccess = e => {
  const g = e.target.result.transaction('kv').objectStore('kv').get('x');
  g.onsuccess = () => out(g.result || 'none');
  g.onerror = () => out('error');
};
</script></body>"""


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        if self.path.startswith("/hit"):
            HITS["n"] += 1
            body = "ok"
        elif self.path.startswith("/store"):
            body = STORE
        elif self.path.startswith("/read"):
            body = READ
        elif self.path.startswith("/prot"):
            cookie = self.headers.get("Cookie", "")
            sid = next((c.split("=", 1)[1] for c in cookie.split("; ") if c.startswith("sid=")), "none")
            body = f"<!doctype html><title>prot</title><p>PROT={sid}</p>"
        else:
            body = "<title>x</title>"
        data = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def check(name, ok, detail=""):
    RESULTS.append({"name": name, "ok": bool(ok), "detail": detail})
    print(("PASS " if ok else "FAIL ") + name + (f"  [{detail}]" if detail and not ok else ""))
    return ok


def git(*args):
    return subprocess.run(["git", "-C", str(h.REPO), *args], capture_output=True, text=True).stdout.strip()


def structured(mcp, tool, args=None, timeout=60):
    return mcp.tool(tool, args, timeout).get("structured") or {}


def text_of(report):
    return ((report.get("observation") or {}).get("text") or {}).get("text") or ""


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("app")
    ap.add_argument("--out")
    args = ap.parse_args()
    app = Path(args.app).resolve()
    scratch = Path(tempfile.mkdtemp(prefix="dozer-clear-"))
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base = f"http://127.0.0.1:{server.server_address[1]}"
    quit_tool = h.build_quit_tool(scratch / "quit-app")
    run = h.Run(app, scratch / "run", gui_args=h.gui_app_args("cef"))
    clear_file = scratch / "clear-now"
    env = {"DOZER_CEF_AUTOTEST_CLEAR_FILE": str(clear_file)}

    def seed_second_project():
        import sqlite3
        project = run.state / "p2"
        project.mkdir(exist_ok=True)
        (project / "README.md").write_text("# p2\n")
        subprocess.run(["git", "init", "-q", str(project)], check=True)
        subprocess.run(["git", "-C", str(project), "add", "README.md"], check=True)
        subprocess.run(["git", "-C", str(project), "-c", "user.email=a@example.test", "-c", "user.name=A",
                        "commit", "-qm", "init"], check=True, stdout=subprocess.DEVNULL)
        now = int(time.time() * 1000)
        with sqlite3.connect(run.state / "dozer.db") as db:
            db.execute("insert into projects(id,path,name,last_active_ms,created_ms) values(?,?,?,?,?)",
                       (2, str(project), "p2", now, now))

    def write_config(active):
        cfg = run.home / "Library/Application Support/ai.byteboy.dozer"
        panel = {"left_view": "Web", "right_view": "Agent", "left_collapsed": False, "right_collapsed": False}
        (cfg / "panel_layouts.json").write_text(json.dumps({"1": panel, "2": panel}))
        (cfg / "open_projects.json").write_text(json.dumps({"project_ids": [active], "active_project_id": active}))

    def open_mcp(project_id, timeout=75):
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                reply = run.uds({"type": "create_session", "name": "shell", "command": "/bin/zsh", "args": [],
                                 "cwd": str(run.state / f"p{project_id}"), "cols": 120, "rows": 40,
                                 "project_id": project_id})
                session = (reply.get("session") or {}).get("id")
                if session:
                    mcp = h.Mcp(app, run.state, run.home, session)
                    if run.legacy_ready(mcp):
                        return mcp, session
                    mcp.close()
            except Exception:
                pass
            time.sleep(0.3)
        raise RuntimeError("MCP never became ready")

    def start(active):
        write_config(active)
        gui = run.launch(extra_env=env)
        base_log = run.log_text().count("CEF target created")
        h.wait_for(lambda: run.log_text().count("CEF target created") > base_log or gui.poll() is not None, 120)
        mcp, session = open_mcp(active)
        run.mcp = mcp
        return gui, mcp, session

    def observe_until(mcp, needle, timeout=40):
        deadline = time.time() + timeout
        last = {}
        while time.time() < deadline:
            last = structured(mcp, "browser_v2_observe", None, 20)
            if needle in text_of(last):
                return last
            time.sleep(0.25)
        return last

    def go(mcp, path, needle):
        legacy_browser.browser_use(mcp, {"tab_id": 0, "action": {"kind": "navigate", "url": base + path}}, 60)
        report = observe_until(mcp, needle)
        return text_of(report), report

    def quit_all():
        ok = run.quit_graceful(quit_tool) is not None
        time.sleep(2)
        return ok

    try:
        run.prepare()
        seed_second_project()

        # ---- session 1: project 2 stores B ----
        gui, mcp, _ = start(2)
        text, _ = go(mcp, "/store?v=B", "STORED-B")
        check("p2: stored cookie+localStorage+IndexedDB = B", "STORED-B" in text, text[:200])
        text, _ = go(mcp, "/read", "READ ")
        check("p2: reads B back", "cookie=sid=B" in text and "ls=B" in text and "idb=B" in text, text[:200])
        check("p2: graceful quit", quit_all())

        # ---- session 2: project 1 stores A, then is cleared ----
        gui, mcp, session = start(1)
        check("p1 starts without p2's data", "sid=B" not in go(mcp, "/read", "READ ")[0])
        text, _ = go(mcp, "/store?v=A", "STORED-A")
        check("p1: stored A", "STORED-A" in text, text[:200])
        text, report = go(mcp, "/read", "READ ")
        check("p1: reads A back", "cookie=sid=A" in text and "ls=A" in text and "idb=A" in text, text[:200])
        text, _ = go(mcp, "/prot", "PROT=")
        check("p1: protected page logged in", "PROT=A" in text, text[:200])
        text, report = go(mcp, "/read", "READ ")
        button = next((e.get("element") for e in (report.get("observation") or {}).get("elements") or []
                       if e.get("name") == "bump"), None)
        check("p1: found the bump button ref", button is not None)
        clicked = structured(mcp, "browser_v2_click", {"element": button})
        time.sleep(0.6)
        check("p1: a click before the clear reaches the server once", HITS["n"] == 1 and clicked.get("status") == "completed",
              f"hits={HITS['n']} {str(clicked)[:200]}")

        # long in-flight wait on a second MCP connection of the same session
        wait_out = {}
        waiter = h.Mcp(app, run.state, run.home, session)

        def long_wait():
            start_at = time.time()
            wait_out["result"] = structured(waiter, "browser_v2_wait",
                                            {"condition": "element_visible", "css": "#never", "timeout_ms": 40000}, 90)
            wait_out["secs"] = time.time() - start_at

        thread = threading.Thread(target=long_wait, daemon=True)
        thread.start()
        time.sleep(1.5)
        before_log = run.log_text()
        t0 = time.time()
        clear_file.write_text("p1")
        done = h.wait_for(lambda: "CEF autotest: clear ok" in run.log_text() or "CEF autotest: clear failed" in run.log_text(), 60)
        after_log = run.log_text()
        check("clear reported ok", done and "CEF autotest: clear ok" in after_log[len(before_log):],
              after_log[len(before_log):][-300:])
        print(f"  clear took {time.time() - t0:.1f}s")
        thread.join(60)
        res = wait_out.get("result") or {}
        check("in-flight agent wait failed promptly instead of completing",
              res.get("status") == "failed" and wait_out.get("secs", 99) < 30,
              f"status={res.get('status')} class={(res.get('error') or {}).get('class')} secs={wait_out.get('secs')}")
        waiter.close()

        stale = structured(mcp, "browser_v2_click", {"element": button})
        time.sleep(0.6)
        check("a ref from before the clear cannot click", stale.get("status") == "failed" and HITS["n"] == 1,
              f"status={stale.get('status')} class={(stale.get('error') or {}).get('class')} hits={HITS['n']}")

        text, _ = go(mcp, "/read", "READ ")
        check("p1 after clear: cookie, localStorage and IndexedDB are empty",
              "cookie=|" in text and "ls=none" in text and "idb=none" in text, text[:200])
        text, _ = go(mcp, "/prot", "PROT=")
        check("p1 after clear: protected page is logged out", "PROT=none" in text, text[:200])
        check("p1: graceful quit", quit_all())

        # ---- session 3: project 2 untouched ----
        gui, mcp, _ = start(2)
        text, _ = go(mcp, "/read", "READ ")
        check("p2 untouched after clearing p1 (cookie, localStorage, IndexedDB = B)",
              "cookie=sid=B" in text and "ls=B" in text and "idb=B" in text, text[:200])
        text, _ = go(mcp, "/prot", "PROT=")
        check("p2 protected page still logged in", "PROT=B" in text, text[:200])
        check("p2: graceful quit", quit_all())
        cef_log = run.state / "logs/dozer-cef.log"
        check("no 'Cannot create profile at path' in the CEF log",
              not cef_log.exists() or "Cannot create profile at path" not in cef_log.read_text(errors="replace"))
    finally:
        run.kill_everything()
        server.shutdown()

    failed = [r for r in RESULTS if not r["ok"]]
    files = git("ls-files", "crates", "Cargo.toml", "Cargo.lock").splitlines()
    newest = max((h.REPO / f).stat().st_mtime for f in files if (h.REPO / f).exists())
    summary = {"app": str(app), "git_commit": git("rev-parse", "--short", "HEAD"), "git_dirty": bool(git("status", "--porcelain")),
               "binaries_newer_than_sources": (app / "Contents/MacOS/dozer").stat().st_mtime >= newest,
               "results": RESULTS, "failed": len(failed), "date": time.strftime("%Y-%m-%d %H:%M:%S")}
    if args.out:
        Path(args.out).write_text(json.dumps(summary, ensure_ascii=False, indent=2))
    print(f"git_commit={summary['git_commit']} git_dirty={summary['git_dirty']} "
          f"binaries_newer_than_sources={summary['binaries_newer_than_sources']}")
    print(f"{len(RESULTS) - len(failed)}/{len(RESULTS)} checks passed")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
