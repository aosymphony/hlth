#!/usr/bin/env python3
"""A stand-in name server: listen on a free loopback UDP port, write the
port to argv[1], answer `ao.example.org` type A with 10.0.0.1 and every
other question NXDOMAIN."""
import os, socket, struct, sys
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("127.0.0.1", 0))
open(sys.argv[1] + ".tmp", "w").write(str(s.getsockname()[1]))
os.rename(sys.argv[1] + ".tmp", sys.argv[1])
while True:
    q, peer = s.recvfrom(4096)
    i, labels = 12, []
    while q[i]:
        labels.append(q[i + 1:i + 1 + q[i]].decode()); i += 1 + q[i]
    qtype = struct.unpack(">H", q[i + 1:i + 3])[0]
    question = q[12:i + 5]
    hit = ".".join(labels).lower() == "ao.example.org" and qtype == 1
    flags = 0x8180 if hit else 0x8183
    head = q[:2] + struct.pack(">HHHHH", flags, 1, 1 if hit else 0, 0, 0)
    ans = b"\xc0\x0c" + struct.pack(">HHIH", 1, 1, 60, 4) + bytes([10, 0, 0, 1]) if hit else b""
    s.sendto(head + question + ans, peer)
