#!/usr/bin/env python3
"""A stand-in for an orcharhino / Foreman+Katello server and its smart
proxies: listen on a free loopback port, write it to argv[1]; the read-only
user's password is argv[2]; argv[3] the answers' directory (positive/,
negative/); argv[4] a comma list of request keys answered from negative/
(the rest from positive/). Answers every GET like the product (basic auth,
401 otherwise); the recorded times are moved by (now - 2026-11-25T12:00Z)
so the answers stay as fresh as they were recorded; the smart proxies'
URLs point at this listener (http) — capsule1 at argv[5], a port nobody
listens on, when given. $STANDIN_LOG, when set, gets every path asked
(no query, no header). Credentials are never logged."""
import base64, datetime, http.server, json, os, re, sys
pw, root = sys.argv[2], sys.argv[3]
neg = set(k for k in (sys.argv[4] if len(sys.argv) > 4 else "").split(",") if k)
dead = sys.argv[5] if len(sys.argv) > 5 else ""
REC = datetime.datetime(2026, 11, 25, 12, 0, 0, tzinfo=datetime.timezone.utc)
SHIFT = datetime.datetime.now(datetime.timezone.utc) - REC
def shift(text):
    def f(m):
        t = datetime.datetime.strptime(m.group(1), "%Y-%m-%d %H:%M:%S").replace(tzinfo=datetime.timezone.utc) + SHIFT
        return t.strftime("%Y-%m-%d %H:%M:%S") + " UTC"
    return re.sub(r"(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d) UTC", f, text)
def key_of(path):
    p, _, q = path.partition("?")
    k = p.strip("/").replace("/", "-")
    if p.startswith("/foreman_tasks/api/tasks"):
        q = q.replace("%20", " ").replace("+", " ").replace("%3D", "=")
        for w in ("paused", "running", "error"):
            if "= " + w in q:
                k = "tasks-" + w
    return k
class H(http.server.BaseHTTPRequestHandler):
    def end_headers(self):
        # HTTP/1.0 without it: the caller may use the connection again before it sees the close
        self.send_header("Connection", "close")
        super().end_headers()

    def send(self, code, body):
        b = body.encode()
        self.send_response(code); self.send_header("Content-Type", "application/json"); self.send_header("Content-Length", str(len(b))); self.end_headers(); self.wfile.write(b)
    def do_GET(self):
        if os.environ.get("STANDIN_LOG"):
            open(os.environ["STANDIN_LOG"], "a").write(self.path.split("?")[0] + "\n")
        if self.headers.get("Authorization", "") != "Basic " + base64.b64encode(("ao-health:" + pw).encode()).decode():
            return self.send(401, '{"error": {"message": "Unable to authenticate user"}}')
        k = key_of(self.path)
        f = os.path.join(root, "negative" if k in neg else "positive", k + ".json")
        if not os.path.exists(f):
            return self.send(404, '{"error": "not found"}')
        body = shift(open(f).read())
        if k == "api-smart_proxies":
            v = json.loads(body)
            port = self.server.server_address[1]
            for r in v["results"]:
                r["url"] = "http://127.0.0.1:%s" % (dead if dead and r["name"].startswith("capsule1") else port)
            body = json.dumps(v)
        self.send(200, body)
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", 0), H)
open(sys.argv[1] + ".tmp", "w").write(str(s.server_address[1]))
os.rename(sys.argv[1] + ".tmp", sys.argv[1])
s.serve_forever()
