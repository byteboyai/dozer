#!/usr/bin/env python3
"""Protected-page fixture for CEF cookie persistence (real Keychain runs).

Routes:
  /protected          401 "LOGIN REQUIRED" unless the session cookie is valid.
  /login?token=...    200 "WELCOME token=..." and sets a persistent HttpOnly cookie.
  /reset              clears the cookie (logout helper for manual checks).
  anything else       200 "FIXTURE OK".

The cookie is a real server-set persistent cookie, so a successful /protected
after a process restart means CEF restored the profile's encrypted cookie jar.
"""
import http.server
import socketserver
import sys
import time
from http import cookies
from urllib.parse import urlparse, parse_qs

TOKEN = "dozer-login-token"


class Handler(http.server.BaseHTTPRequestHandler):
    def _send(self, status, body, extra_headers=()):
        payload = body.encode("utf-8")
        self.send_response(status)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(payload)))
        for header in extra_headers:
            self.send_header(*header)
        self.end_headers()
        self.wfile.write(payload)

    def _session(self):
        jar = cookies.SimpleCookie(self.headers.get("Cookie", ""))
        morsel = jar.get("dozer_session")
        return morsel.value if morsel else ""

    def do_GET(self):
        path = urlparse(self.path)
        if path.path == "/protected":
            if self._session() == TOKEN:
                self._send(200, "WELCOME SESSION VALID")
            else:
                # 200 with a denial body keeps the probe's HTTP main-document
                # check meaningful; access is still decided by the cookie.
                self._send(200, "LOGIN REQUIRED")
            return
        if path.path == "/login":
            token = parse_qs(path.query).get("token", [""])[0]
            if token != TOKEN:
                self._send(403, "BAD TOKEN")
                return
            self._send(
                200,
                "WELCOME LOGIN OK",
                [("Set-Cookie", f"dozer_session={TOKEN}; Path=/; Max-Age=86400; HttpOnly; SameSite=Lax")],
            )
            return
        if path.path == "/reset":
            self._send(200, "LOGGED OUT", [("Set-Cookie", "dozer_session=; Path=/; Max-Age=0")])
            return
        if path.path == "/slow":
            time.sleep(float(parse_qs(path.query).get("s", ["3"])[0]))
            self._send(200, "SLOW PAGE READY")
            return
        self._send(200, "FIXTURE OK")

    def log_message(self, fmt, *args):
        print(f"{self.client_address[0]}:{self.client_address[1]} {fmt % args}", file=sys.stderr, flush=True)


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    # Chromium opens preconnect sockets that send nothing; a single-threaded
    # server blocks on that connection and every real request hangs.
    daemon_threads = True


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8125
    with Server(("127.0.0.1", port), Handler) as httpd:
        print(f"login fixture on http://127.0.0.1:{port}", file=sys.stderr, flush=True)
        httpd.serve_forever()


if __name__ == "__main__":
    main()
