#!/usr/bin/env python3
"""A stand-in TLS endpoint: listen on a free loopback port with the
certificate argv[1] and its key argv[2], write the port to argv[3]; every
connection completes the handshake and is closed."""
import os, socket, ssl, sys, threading
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(sys.argv[1], sys.argv[2])
srv = socket.socket(); srv.bind(("127.0.0.1", 0)); srv.listen(16)
open(sys.argv[3] + ".tmp", "w").write(str(srv.getsockname()[1]))
os.rename(sys.argv[3] + ".tmp", sys.argv[3])
def one(c):
    try:
        with ctx.wrap_socket(c, server_side=True) as s:
            s.settimeout(5)
            try: s.recv(1)
            except Exception: pass
    except Exception:
        c.close()
while True:
    c, _ = srv.accept()
    threading.Thread(target=one, args=(c,), daemon=True).start()
