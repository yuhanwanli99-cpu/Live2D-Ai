#!/usr/bin/env python3
"""Loopback chat SSE and PCM for the session entry test."""
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
LOG = sys.argv[2]


class Handler(BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length)
        with open(LOG, "ab") as handle:
            handle.write(body + b"\n---\n")
        if "audio" in self.path or "speech" in self.path:
            pcm = bytes([1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0])
            self._send(200, "audio/pcm", pcm)
            return
        payload = (
            'data: {"choices":[{"delta":{"content":"ok."}}]}\n\n'
            "data: [DONE]\n\n"
        ).encode()
        self._send(200, "text/event-stream", payload)

    def _send(self, status, content_type, payload):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, fmt, *args):
        return


ThreadingHTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
