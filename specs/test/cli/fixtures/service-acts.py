#!/usr/bin/env python3
"""A stand-in systemctl (TEST DATA): three services of a node, their states in the folder of this file.

It keeps systemd's rule of ConditionPathExists: a start finds the door closed while the mark of a stop is there. Every act is written to acts.log, every question to asked.log, no program of the host is asked."""
import json
import os
import socket
import sys

DIR = os.path.dirname(os.path.realpath(__file__))
STATE = os.path.join(DIR, "state.json")
DATA = open(os.path.join(DIR, "data")).read().strip()
UNITS = ["wikijs-node.service", "kc-node.service", "ao-wfen.service"]
state = json.load(open(STATE)) if os.path.exists(STATE) else {u: ["active", 1] for u in UNITS}
verb, args = sys.argv[1], sys.argv[2:]
units = args[args.index("--") + 1:] if "--" in args else []
open(os.path.join(DIR, "asked.log"), "a").write(verb + "\n")
marked = lambda u: os.path.exists(f"{DATA}/moni/stopped/{u}+{socket.gethostname()}")

if verb == "show":
    asked = args[args.index("-p") + 1].split(",")
    for u in units:
        if u not in state:
            print(f"Id={u}\nLoadState=not-found\n")
            continue
        s, n = state[u]
        have = {"Id": u, "LoadState": "loaded", "ActiveState": s, "SubState": "running" if s == "active" else "dead", "UnitFileState": "enabled", "InvocationID": str(n), "KillMode": "process",
                # (a group of its own: an empty answer would let the program count the processes of this host's real service)
                "ControlGroup": f"/stand-in.slice/{u}"}
        print("".join(have.get(k, "") + "\n" for k in asked) if "--value" in args else "".join(f"{k}={have.get(k, '')}\n" for k in asked))
elif verb == "cat":
    print(f"[Unit]\nConditionPathExists=!{DATA}/moni/stopped/%n+%H")
elif not verb.startswith(("-", "list-", "is-")):  # (those are questions)
    with open(os.path.join(DIR, "acts.log"), "a") as f:
        f.write(" ".join([verb, *units]) + "\n")
    for u in units:
        if verb == "stop":
            state[u][0] = "inactive"
        elif verb in ("start", "restart") and not marked(u):
            state[u] = ["active", state[u][1] + 1]
    json.dump(state, open(STATE, "w"))
