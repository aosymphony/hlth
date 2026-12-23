#!/usr/bin/env bash
# THE HARDWARE CHECKS ON REAL HARDWARE — a recorded run on an AO node
# (ao01–03), read-only: what the agent's hardware checks say about the
# node's real drives, md arrays, memory (EDAC), machine checks, InfiniBand
# ports and subnet manager, GPUs and HSM token, beside the raw readings they
# were made from, so a reviewer can tell a right verdict from a wrong
# reading ("live = real product": linux moves from recorded answers to live
# once a run of every node is kept and reviewed).
#
#   scripts/live-hw-record.sh [--out DIR] [--aoex aoex]
#
# Runs as the agent's account (aoadm) or any account that may run
# `aoex hlth check`: it reads /proc, /sys, the node's published readings
# (/run/ao-read) and asks `aoex hlth check` — it changes nothing, starts no
# helper as root and writes only into DIR (default
# $AO_DATA/hlth/live-hw/<node>-<UTC time>). Exit 0: recorded and every
# hardware check family the node has answered with a reading; 1: a family
# the node has (the hardware is there) gave no check or a "not measurable"
# one — the record says which; 2: the run itself could not be made.
set -uo pipefail
aoex=aoex
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out="$2"; shift 2;;
    --aoex) aoex="$2"; shift 2;;
    -h|--help) sed -n '2,20p' "$0"; exit 0;;
    *) echo "live-hw-record: unknown argument $1" >&2; exit 2;;
  esac
done
node=$(hostname -s)
ts=$(date -u +%Y%m%dT%H%M%SZ)
out="${out:-${AO_DATA:-/var/lib/ao}/hlth/live-hw/${node}-${ts}}"
mkdir -p "$out/raw" || { echo "live-hw-record: cannot write $out" >&2; exit 2; }
command -v "$aoex" >/dev/null 2>&1 || { echo "live-hw-record: $aoex not found" >&2; exit 2; }

# 1. the raw readings (read-only; an absent one is said, never an error)
raw() { local name=$1; shift; { "$@" > "$out/raw/$name" 2>&1; } || echo "(exit $?)" >> "$out/raw/$name"; }
raw mdstat cat /proc/mdstat
raw edac sh -c 'for d in /sys/devices/system/edac/mc/mc*; do [ -d "$d" ] && echo "$d ce=$(cat $d/ce_count 2>/dev/null) ue=$(cat $d/ue_count 2>/dev/null)"; done; true'
raw infiniband sh -c 'for p in /sys/class/infiniband/*/ports/*; do [ -d "$p" ] && echo "$p $(cat $p/state 2>/dev/null) $(cat $p/rate 2>/dev/null)"; done; true'
raw block lsblk -d -o NAME,MODEL,SERIAL,ROTA,TRAN,SIZE
raw gpus sh -c 'command -v nvidia-smi >/dev/null && nvidia-smi -L || echo "no nvidia-smi"'
raw ro-readings sh -c 'ls -l /run/ao-read 2>&1; for f in /run/ao-read/*.out; do [ -f "$f" ] && { echo "== $f"; head -c 20000 "$f"; echo; }; done; true'
raw kernel uname -a

# 2. what the agent's checks say (cheap: md, EDAC, machine checks, InfiniBand, GPUs; request: drives, SM, HSM)
"$aoex" hlth check --class cheap --component node --output json > "$out/cheap.json" 2> "$out/cheap.err"; echo $? > "$out/cheap.rc"
"$aoex" hlth check --class request --component node --output json > "$out/request.json" 2> "$out/request.err"; echo $? > "$out/request.rc"
for f in cheap request; do
  python3 -c 'import json,sys; json.load(open(sys.argv[1]))' "$out/$f.json" 2>/dev/null || { echo "live-hw-record: aoex hlth check --class $f gave no answer (see $out/$f.err)" >&2; exit 2; }
done

# 3. the verdict per hardware family: the hardware there (from the raw
#    readings) against the checks the agent made
python3 - "$out" <<'PY'
import json, os, re, sys
out = sys.argv[1]
checks = {}
for f in ("cheap", "request"):
    for k, arr in json.load(open(os.path.join(out, f + ".json")))["checks"].items():
        for c in arr:
            checks[k] = c
raw = lambda n: open(os.path.join(out, "raw", n), errors="replace").read()
there = {
    "md": bool(re.search(r"^md\d+ :", raw("mdstat"), re.M)),
    "edac": "mc" in raw("edac") and "ce=" in raw("edac"),
    "machine-check": True,
    "disk-health": bool(raw("block").strip().splitlines()[1:]),
    "ib": "ACTIVE" in raw("infiniband"),
    "ib-sm": "ACTIVE" in raw("infiniband"),
    "gpu": raw("gpus").startswith("GPU "),
    "hsm": "ao-hsm-read.out" in raw("ro-readings"),
}
def family(k):
    name = k.split("node:", 1)[-1]
    for f in there:
        if name == f or name.startswith(f + ":"):
            return f
    return None
rows, bad = [], []
for f, hw in there.items():
    mine = {k: c for k, c in checks.items() if family(k) == f}
    unmeasured = [k for k, c in mine.items() if "not measurable" in c.get("output", "") or "not installed" in c.get("output", "") or "refused" in c.get("output", "")]
    if not hw:
        verdict = "no hardware" if not mine else "checks without hardware"
    elif not mine:
        verdict = "MISSING: the hardware is there, no check"
    elif unmeasured:
        verdict = "UNREAD: " + ", ".join(sorted(unmeasured))
    else:
        verdict = "read: " + ", ".join(f"{k}={c['status']}" for k, c in sorted(mine.items()))
    if verdict.startswith(("MISSING", "UNREAD")):
        bad.append(f)
    rows.append({"family": f, "hardware": hw, "checks": len(mine), "verdict": verdict})
summary = {"node": os.uname().nodename.split(".")[0], "families": rows, "complete": not bad}
json.dump(summary, open(os.path.join(out, "summary.json"), "w"), indent=2)
with open(os.path.join(out, "summary.md"), "w") as m:
    m.write(f"# hlth hardware checks, recorded run on {summary['node']}\n\n| family | hardware | checks | verdict |\n|---|---|---|---|\n")
    for r in rows:
        m.write(f"| {r['family']} | {'yes' if r['hardware'] else 'no'} | {r['checks']} | {r['verdict']} |\n")
print(open(os.path.join(out, "summary.md")).read())
sys.exit(1 if bad else 0)
PY
rc=$?
echo "live-hw-record: recorded in $out"
exit $rc
