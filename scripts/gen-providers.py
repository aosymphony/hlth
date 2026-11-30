#!/usr/bin/env python3
"""hlth's providers: the outside products whose health hlth READS (user
2026-11-25: "all providers of all families should be displayed like in
prot").

Writes specs/extension-points.yaml (the points hlth HOSTS) and one manifest
part per product in specs/providers/<provider>.yaml (ao/docs/md/
provider-concept.md §2.3). Two purposes:

- hlth.adapter@1 — the native health signal of a platform service AO runs
  on (Ceph, the PostgreSQL formations, Keycloak, Pomerium, HAProxy,
  Wiki.js, the node itself), switched on in the estate's hlth.yaml.
- hlth.provider-probe@1 — provider health: reach, TLS and login of a prvd
  connection, and for Foreman / Katello the product's own health.

`state` is true to the code: `live` only where a run against a real system
is on record (the note names it); `partial` = wired, proven against recorded
answers or a stand-in only. A provider another family already describes
keeps its id, title, vendor, class and subclass. Run it from the repository
root; it writes (--check compares):

    scripts/gen-providers.py && aoex prvd check

    scripts/gen-providers.py            write the parts and specs/extension-points.yaml
    scripts/gen-providers.py --check    write nothing; exit 1 when a file is stale
"""
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "specs" / "providers"

CHECK = "--check" in sys.argv[1:]      # compare with the committed files, write nothing; exit 1 when one is stale
WRITTEN, STALE = set(), []


def put(path, text):
    """Write `text` to `path` — with --check compare instead."""
    WRITTEN.add(path)
    if not CHECK:
        path.write_text(text)
    elif not path.is_file() or path.read_text() != text:
        STALE.append(path)


def drop(path):
    """Remove a part no row writes any more — with --check it is stale."""
    if CHECK:
        if path not in WRITTEN:
            STALE.append(path)
    else:
        path.unlink()


def checked():
    """--check: say what is stale and exit (0 current, 1 stale)."""
    if CHECK:
        for p in STALE:
            print(f"stale: {p.relative_to(ROOT)} — run scripts/gen-providers.py")
        print(f"{len(WRITTEN)} file(s), {len(STALE)} stale")
        sys.exit(1 if STALE else 0)

ADAPTER = "hlth.adapter@1"
PROBE = "hlth.provider-probe@1"
L = "hlth-lib"
T = "tiny"
UNIT = "proven by unit tests on recorded command output and answers; no run against the service is on record"


def adapter(name, checks, how, live=""):
    """`live`: the run against the real product (a scenario of this
    repository that starts it in podman) — the contribution is then live."""
    if live:
        return (ADAPTER, name, L, ["check"], T, "live", f"the adapter `{name}` of hlth.yaml — {checks}; read through {how}; proven live: {live}; the parsers are unit-tested on recorded answers")
    return (ADAPTER, name, L, ["check"], T, "partial", f"the adapter `{name}` of hlth.yaml — {checks}; read through {how}; {UNIT}")


def login(ctype, call, live=""):
    """`live`: the run against the real product (a scenario of this
    repository that starts it in podman) — the contribution is then live."""
    head = (f"a prvd connection of type `{ctype}` is a provider of provider health: reach (TCP), TLS (the certificate's expiry) and login ({call}, read-only); ")
    if live:
        return (PROBE, ctype, L, ["reach", "login"], T, "live", head + f"proven live: {live}; the provider tree and verdict against a stand-in (scenario provider-health)")
    return (PROBE, ctype, L, ["reach", "login"], T, "partial", head + "proven against a stand-in answering like the product (scenario provider-health) — no instance was probed")


# (provider, title, vendor, class, subclass, also, what hlth does with it, supports, connections, [contributions])
P = [
    ("linux", "Linux (the local POSIX shell)", "the Linux and GNU projects", "workload", "hosts", [],
     "the node AO runs on — its disks, inodes, software RAID arrays, memory, load, failed units, time sync, its drives' health and its InfiniBand subnet manager", [], [], [
        (ADAPTER, "node", L, ["check"], T, "partial",
         "the adapter `node` of hlth.yaml — disk and inodes per path (statvfs), memory and load (/proc), failed units (systemctl), md arrays (/proc/mdstat, mdadm --detail where readable), time sync (chronyc, else timedatectl), the drives' SMART / NVMe health and multipath paths through the node kit's read-only helper ao-blk-health-read (`sudo -n`; check disk-health, a baseline per drive), the InfiniBand subnet manager each active InfiniBand port sees through the kit's read-only helper ao-ib-sm-read (`sudo -n`, sminfo; check ib-sm), the file system of every Ceph mon store and the build caches on it (the mount table; check ceph-mon-fs), the size of every build cache against its expected size (the size record in it: the trim's, op/ao fleet/nodes/install/build-cache-trim.sh, in the build directory; the gate kit's, fleet/gate/kit/cache-size.py, in a gate tree's target and home; check build-cache); the disk and failed-unit checks run on the gate host itself (scenario check-probes, the clock switched off there), the md check on recorded /proc/mdstat (scenario md-mirror), disk-health runs the real helper in its test mode over stand-in smartctl, multipath and sudo (scenario disk-health) and its parser is unit-tested on the helper's output recorded on a lab node, ib-sm runs the real helper in its test mode over stand-in sminfo, sysfs and sudo (scenario ib-sm; no InfiniBand in the lab), ceph-mon-fs on a recorded mount table of ao02's layout (scenario ceph-mon-fs), build-cache on records above, within and without an expected size, a gate tree's record under two names (scenario build-cache-size)"),
    ]),
    ("ceph", "Ceph", "the Ceph project", "storage", "object", [],
     "the Ceph cluster under AO — its health, monitor quorum and OSDs", [], [],
     [adapter("ceph", "`health`, `quorum`, `osds`", "`ceph health`, `ceph quorum_status`, `ceph osd stat`",
             "scenario ceph-live runs a Ceph 19.2 cluster (one monitor, one manager, two memstore OSDs) in podman — HEALTH_OK, an OSD down (OSD_DOWN), the monitor down")]),
    ("postgresql", "PostgreSQL", "PostgreSQL Global Development Group", "database", "relational", [],
     "the PostgreSQL formations AO keeps its state in (pg_auto_failover) — monitor, primary, standbys, pooler", [], [],
     [adapter("formations", "`monitor`, `primary`, `standbys`, `pooler` per formation `pg-<formation>`", "the formation's pg_auto_failover state and the pooler's state",
             "scenario formation-live runs a pg_auto_failover 2.2 formation (monitor + two PostgreSQL 18 nodes) in podman — healthy, the standby stopped (wait_primary), the monitor stopped")]),
    ("keycloak", "Keycloak", "the Keycloak project (CNCF)", "identity", "", [],
     "the Keycloak members of AO's login path — is each ready", [], [],
     [adapter("keycloak", "`ready:<node>` and the rule over the members", "a GET of each member's readiness endpoint",
             "scenario login-path-live starts Keycloak 26.8, Wiki.js 2.5, Pomerium 0.33 and HAProxy 3.2 in podman — Keycloak ready, then stopped")]),
    ("pomerium", "Pomerium", "Pomerium Inc.", "identity", "", [],
     "the Pomerium entry points of AO's login path — does each answer", [], [],
     [adapter("pomerium", "`entry:<node>` and the rule over the members", "a GET of each entry (an answer below HTTP 500 passes)",
             "scenario login-path-live starts Keycloak 26.8, Wiki.js 2.5, Pomerium 0.33 and HAProxy 3.2 in podman — Pomerium's entry serving the Wiki.js behind it")]),
    ("haproxy", "HAProxy", "HAProxy Technologies and the HAProxy project", "network", "load-balancers", [],
     "the HAProxy in front of AO — its ports, backends and the certificate sync", [], [],
     [adapter("haproxy", "`port:<addr>`, `backends`, `cert-sync`", "a TCP connect per port, the stats CSV and the age of the certificate sync",
             "scenario login-path-live starts Keycloak 26.8, Wiki.js 2.5, Pomerium 0.33 and HAProxy 3.2 in podman — the entry port and the stats CSV of a backend with one server down, then both (the certificate sync's age is a file's, unit-tested)")]),
    ("wikijs", "Wiki.js", "requarks.io", "other", "", [],
     "the Wiki.js instances serving AO's documentation (class other: a wiki, no class names it) — does each serve a page", [], [],
     [adapter("wikijs", "`page:<instance>`, `serving`", "a GET of a page per instance",
             "scenario login-path-live starts Keycloak 26.8, Wiki.js 2.5, Pomerium 0.33 and HAProxy 3.2 in podman — a page of an installed Wiki.js, directly and through Pomerium")]),
    ("katello", "Red Hat Satellite · Foreman with Katello · orcharhino", "Red Hat · The Foreman project · ATIX AG", "other", "", [],
     "the health of a Foreman / Katello server and its smart proxies, read-only — status, services, Pulp, Candlepin, tasks, manifest, capsule sync",
     ["Foreman 5.0.1 with Katello 5.0.1, pulpcore 3.105 (tested)", "orcharhino 6.x / 7.x", "Red Hat Satellite 6.13–6.17"], ["katello"], [
        (PROBE, "katello", L, ["reach", "login", "health"], T, "live",
         "a connection of type `katello` (`foreman`, `orcharhino`, `satellite` alike) gets reach, TLS, login and the product's own checks: `status`, `ping:<service>`, `pulp:*`, `candlepin`, `tasks:*`, `manifest:<org>`, `proxies`, `proxy:<name>:reach|tls|features|sync` — proven live against a Foreman 5.0.1 + Katello 5.0.1 server with a read-only user (docs/md/orcharhino-health.md): every server check, the proxy list and a proxy's features; a mirroring capsule's sync states, a failing Katello service, a suspended Candlepin and paused tasks are proven against recorded answers only (scenario orcharhino-health runs against a stand-in)"),
    ]),
    ("servicenow", "ServiceNow", "ServiceNow", "itsm", "", [],
     "can AO reach a ServiceNow instance and log in to it", [], ["servicenow"],
     [login("servicenow", "GET /api/now/table/sys_properties?sysparm_limit=1 with basic auth")]),
    ("hashicorp-vault", "HashiCorp Vault", "HashiCorp (IBM)", "secrets", "", [],
     "can AO reach a Vault and is its token accepted", [], ["vault"],
     [login("vault", "GET /v1/auth/token/lookup-self with the token",
            "scenario providers-live starts HashiCorp Vault 1.20 (dev server) in podman — the token accepted, a wrong one refused (HTTP 403), the server stopped fails on reach")]),
    ("gitlab", "GitLab", "GitLab Inc.", "identity", "", ["workflow"],
     "can AO reach a GitLab and is its token accepted", [], ["gitlab"],
     [login("gitlab", "GET /api/v4/user with the private token",
            "scenario gitlab-live starts GitLab CE 18.5 (Omnibus) in podman — a read_api token of root accepted, a wrong one refused (HTTP 401)")]),
    ("kubernetes", "Kubernetes", "CNCF", "container", "orchestrator", ["workload"],
     "can AO reach a Kubernetes API and is its token accepted", [], ["kubernetes"],
     [login("kubernetes", "GET /api with the bearer token",
            "scenario providers-live starts a Kubernetes 1.31 API server (k3s) in podman — TLS against the cluster's CA, the token accepted, a wrong one refused (HTTP 401)")]),
]

# the versions a live scenario ran against (marked tested; a part that is not
# live drops the mark)
TESTED = {
    "ceph": ["Ceph 19.2 Squid (tested)"],
    "postgresql": ["PostgreSQL 18.7 with pg_auto_failover 2.2 (tested)"],
    "keycloak": ["Keycloak 26.8 (tested)"],
    "pomerium": ["Pomerium 0.33 (tested)"],
    "haproxy": ["HAProxy 3.2 (tested)"],
    "wikijs": ["Wiki.js 2.5 (tested)"],
    "hashicorp-vault": ["HashiCorp Vault 1.20 (tested)"],
    "kubernetes": ["Kubernetes 1.31 — k3s (tested)"],
    "gitlab": ["GitLab CE 18.5 (tested)"],
}
P = [row[:7] + (row[7] + TESTED.get(row[0], []),) + row[8:] for row in P]


HEAD = """# hlth's manifest part for this provider (ao/docs/md/provider-concept.md
# §2.3): what hlth does with the outside system for ITS purpose — reading its
# health. WRITTEN BY scripts/gen-providers.py — edit the script, not this
# file. Checked by `aoex prvd check`. `state: live` = proven against a real
# system (the note names the run); `partial` = wired, proven against
# recorded answers or a stand-in only.
"""

POINTS = """# The extension points hlth HOSTS (ao/docs/md/provider-concept.md §2.3): the
# ways hlth reads an outside system's health. A part in
# specs/providers/<p>.yaml names a point here as hlth.<point>@<contract>;
# `aoex prvd check` refuses an undeclared point. WRITTEN BY
# scripts/gen-providers.py.
family: hlth
points:
  - id: hlth.adapter
    contract: 1
    what: reads the native health signal of a platform service AO runs on and turns it into checks with warn and fail thresholds
    rust: hlth_lib::adapters
    protocol: {operations: [check]}
    selection: "the adapter switched on in the estate's hlth.yaml (node, ceph, formations, keycloak, pomerium, haproxy, wikijs)"
    external: false
  - id: hlth.provider-probe
    contract: 1
    what: provider health — reach, TLS and login of a provider's connection, and the product's own health where an adapter reads it
    rust: hlth_lib::providers
    protocol: {operations: [reach, login, health]}
    selection: "the type of a prvd connection of the estate (or an entry of `providers.list` in hlth.yaml)"
    external: false
"""


def q(s: str) -> str:
    return '"' + s.replace("\\", "\\\\").replace('"', '\\"') + '"'


ORDER = {"live": 0, "partial": 1, "planned": 2, "stub": 3}


def part(p, title, vendor, cls, sub, also, what, sup, conns, contribs):
    state = min((c[5] for c in contribs), key=ORDER.get)
    if state != "live":
        sup = [s.replace(" (tested)", "") for s in sup]
    y = HEAD + f"provider: {p}\ntitle: {q(title)}\nvendor: {q(vendor)}\nwhat: {q(what)}\nclass: {cls}\n"
    if sub:
        y += f"subclass: {sub}\n"
    if also:
        y += f"also: [{', '.join(also)}]\n"
    y += "version: 0.1.0\n"
    if sup:
        y += "supports:\n" + "".join(f"  - {q(s)}\n" for s in sup)
    y += f"state: {state}\nlicence: MPL-2.0\n"
    if conns:
        y += f"connections: [{', '.join(conns)}]\n"
    y += "contributes:\n"
    for point, name, crate, ops, edition, st, note in contribs:
        y += (f"  - point: {point}\n    name: {name}\n    load: builtin\n    crate: {crate}\n"
              f"    operations: [{', '.join(ops)}]\n    edition: {edition}\n    state: {st}\n    note: {q(note)}\n")
    return y


def main():
    OUT.mkdir(parents=True, exist_ok=True)
    names, counts = set(), {}
    for row in P:
        text = part(*row)
        put(OUT / f"{row[0]}.yaml", text)
        names.add(f"{row[0]}.yaml")
        st = text.split("\nstate: ")[1].split("\n")[0]
        counts[st] = counts.get(st, 0) + 1
    for old in OUT.glob("*.yaml"):
        if old.name not in names and "gen-providers.py" in old.read_text():
            drop(old)
    put(ROOT / "specs" / "extension-points.yaml", POINTS)
    checked()
    print(f"wrote {len(names)} part(s) {counts} and specs/extension-points.yaml")


if __name__ == "__main__":
    main()
