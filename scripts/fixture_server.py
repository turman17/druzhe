#!/usr/bin/env python3
"""Fixture server for the bench: serves fixtures/sites and answers every POST with 200 `{}`,
appending one `{"path", "body"}` JSON line per POST to $POST_LOG (when set; a runner that
imports `serve` sets `server.post_log` instead, per run).

Usage: fixture_server.py [port]   (port 0 or none: a free port, printed as the first line)
"""
import http.server
import json
import os
import sys
import threading
from pathlib import Path

SITES = Path(__file__).resolve().parent.parent / "fixtures" / "sites"
_lock = threading.Lock()


class Handler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(SITES), **kwargs)

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(n).decode("utf-8", "replace")
        log = getattr(self.server, "post_log", None) or os.environ.get("POST_LOG")
        if log:
            with _lock, open(log, "a") as f:
                f.write(json.dumps({"path": self.path.split("?")[0], "body": body}) + "\n")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *args):
        pass


def serve(port=0):
    """Starts the server on 127.0.0.1 in a daemon thread; returns it (base URL via .url)."""
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), Handler)
    srv.url = f"http://127.0.0.1:{srv.server_address[1]}"
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


if __name__ == "__main__":
    srv = serve(int(sys.argv[1]) if len(sys.argv) > 1 else 0)
    print(srv.url, flush=True)
    try:
        threading.Event().wait()
    except KeyboardInterrupt:
        srv.shutdown()
