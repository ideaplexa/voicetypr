#!/usr/bin/env python3
"""Local stand-in for the licence backend, for measurement runs only.

Debug builds of the CLI check the trial at VOICETYPR_API_URL (release builds
always use the production host and ignore it). Measurement runs use a debug
build with its own identifier, so it has no licence; this answers
POST /api/v1/trial/status (and the older /trial/check) with an active trial
and nothing else; it never starts one. It never
records the device hash it receives.

  python3 -I scripts/real-speech/trial_stub.py --port 4025
  VOICETYPR_API_URL=http://127.0.0.1:4025/api/v1 <debug voicetypr> transcribe ...
"""
import argparse, datetime, json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        if self.path not in ("/api/v1/trial/status", "/api/v1/trial/check"):
            self.send_response(404)
            self.end_headers()
            return
        expires = (datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=7)).isoformat()
        body = json.dumps({"success": True, "data": {"started": True, "isExpired": False, "daysLeft": 7, "expiresAt": expires}}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=4025)
    ThreadingHTTPServer(("127.0.0.1", ap.parse_args().port), Handler).serve_forever()
