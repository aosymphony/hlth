#!/usr/bin/env python3
"""A stand-in health agent: service-groups.py NODE PORT [older|down] answers /health/service-groups (TEST DATA).

With `older` it is an agent of the release before: it does not know the path and says 404, as every agent does for a path it does not have.
With `down` its keycloak is stopped. Asked for `?now=true` it says that it looked now."""
import http.server
import json
import sys

NODE, PORT = sys.argv[1], int(sys.argv[2])
OLDER = sys.argv[3:] == ["older"]
DOWN = sys.argv[3:] == ["down"]


def one(name, together, **more):
    return dict({"name": name, "together": together, "units": 1, "running": 1, "state": "active (running)", "enabled": True}, **more)


ANSWER = {"node": NODE, "time": "", "format": 2, "groups": [
    one("aopg2", "standby", leads=NODE == "n2", started={"what": "container", "by": "pg_autoctl", "chain": ["systemd (apps-pg.service)", "podman (container apps-pg)", "pg_autoctl", "postgres"]}), one("keycloak", "active", **({"running": 0, "state": "inactive (dead)"} if DOWN else {})), one("guip", "copies"), one("ceph", "consensus")]}


class Agent(http.server.BaseHTTPRequestHandler):
    def end_headers(self):
        # HTTP/1.0 without it: the caller may use the connection again before it sees the close
        self.send_header("Connection", "close")
        super().end_headers()

    def do_GET(self):
        path, _, query = self.path.partition("?")
        known = path == "/health/service-groups" and not OLDER
        body = json.dumps(dict(ANSWER, now=query == "now=true") if known else {"status": "fail", "output": f"no such path: {self.path}"}).encode()
        self.send_response(200 if known else 404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


http.server.HTTPServer(("127.0.0.1", PORT), Agent).serve_forever()
