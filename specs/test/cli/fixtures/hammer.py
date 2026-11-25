#!/usr/bin/env python3
"""GET argv[2] requests in argv[3] parallel streams across the agent's five
answers at http://127.0.0.1:<argv[1]>; every answer must be health JSON with
a status word. Prints the count."""
import concurrent.futures as cf, json, sys, urllib.error, urllib.request
port, n, streams = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
paths = (["/health", "/health/merged", "/health/model", "/health/live", "/health/ready"] * n)[:n]
def get(p):
    try:
        b = urllib.request.urlopen("http://127.0.0.1:%s%s" % (port, p), timeout=20).read()
    except urllib.error.HTTPError as e:
        b = e.read()
    return json.loads(b)["status"]
res = list(cf.ThreadPoolExecutor(streams).map(get, paths))
assert len(res) == n and all(s in ("pass", "warn", "fail") for s in res), res
print(len(res))
