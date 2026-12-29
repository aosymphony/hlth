#!/usr/bin/env python3
"""A stand-in for the providers of the fixture estate: listen on a free
loopback port, write the port to argv[1]; the credentials expected are
argv[2] (ServiceNow's password), argv[3] (Vault's token), argv[4]
(Grafana's token), argv[5] (Veeam's password). Answers like the products would to their read-only
calls: ServiceNow's table API with basic auth (401 otherwise, and always
under /refuse), Vault's lookup-self with X-Vault-Token, any other path
with the bearer token or Veeam's user and password. Credentials are never logged."""
import base64, http.server, os, sys
snow, vault, graf, veeam = sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5]
class H(http.server.BaseHTTPRequestHandler):
    def end_headers(self):
        # HTTP/1.0 without it: the caller may use the connection again before it sees the close
        self.send_header("Connection", "close")
        super().end_headers()

    def answer(self, code):
        b = b'{"ok": true}' if code == 200 else b'{"error": "unauthorized"}'
        self.send_response(code); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_GET(self):
        auth = self.headers.get("Authorization", "")
        if self.path.startswith("/refuse"):
            return self.answer(401)
        if self.path.startswith("/api/now/table/"):
            ok = auth == "Basic " + base64.b64encode(("ao-reader:" + snow).encode()).decode()
            return self.answer(200 if ok else 401)
        if self.path.startswith("/v1/auth/token/lookup-self"):
            return self.answer(200 if self.headers.get("X-Vault-Token") == vault else 403)
        veeam_ok = auth == "Basic " + base64.b64encode(("svc-ao:" + veeam).encode()).decode()
        return self.answer(200 if auth == "Bearer " + graf or veeam_ok or not auth else 401)
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
open(sys.argv[1] + ".tmp", "w").write(str(s.server_address[1]))
os.rename(sys.argv[1] + ".tmp", sys.argv[1])
s.serve_forever()
