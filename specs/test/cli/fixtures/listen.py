#!/usr/bin/env python3
"""A stand-in service: listen on a free loopback port, write the port to
argv[1], answer every GET with 200 and argv[2] (default 'ok')."""
import http.server, sys
body = (sys.argv[2] if len(sys.argv) > 2 else "ok").encode()
class H(http.server.BaseHTTPRequestHandler):
    def end_headers(self):
        # HTTP/1.0 without it: the caller may use the connection again before it sees the close
        self.send_header("Connection", "close")
        super().end_headers()

    def do_GET(self):
        self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    def log_message(self, *a): pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
open(sys.argv[1] + ".tmp", "w").write(str(s.server_address[1]))
import os; os.rename(sys.argv[1] + ".tmp", sys.argv[1])
s.serve_forever()
