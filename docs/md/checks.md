---
kind: reference
topic: checks
---

# HLTH checks

*What the health family checks, how a check's status is decided, how the checks roll up and how a change becomes an alert. The design: "AO health check architecture".*

## Two scopes: AO health and provider health

| Scope | What it answers for | Tree | Verdict |
|---|---|---|---|
| `ao` — AO health | AO's own platform: the families, their daemons, the services AO runs for itself (Ceph, the PostgreSQL formations, Keycloak, Pomerium, HAProxy, Wiki.js), the nodes, the secrets, the certificates | estate → offer → service → node → check | the estate's |
| `provider` — provider health | every provider registered with prvd on the estate: databases, hypervisors, network devices, storage arrays, SAP, ServiceNow, cloud accounts, backup products … | providers → class → subclass → provider → check | the worst class's |

- A check belongs to the provider scope when its component is `provider` (a provider's check) or `providers` (the sources); every other check is AO's.
- Each scope has its own tree, verdict, events (`hlth.ao.*`, `hlth.provider.*`) and report; `--scope all` shows both.
- The JSON answer `/health/model?scope=ao|provider|all`; the GUI's Health window shows the two sections, Dashboards › Reporting a report per scope.

## The contract

- Every answer is `application/health+json`: `status` (`pass`, `warn`, `fail`), `serviceId`, `releaseId`, `output` (the deciding check and its reason), `checks` keyed `<component>:<check>` (a remote one `<node>/<component>:<check>`).
- Each check carries `componentId`, `status`, `observedValue` and `observedUnit`, `time`, `output`, `probe` (kind and target), `node` (who measured), `about` (what it is about), `since`, `measured` (the status this run when the hold kept another), `accepted` (the allow-list entry).
- The draft's optional fields: a check that is not pass and probed an http(s) URL carries `affectedEndpoints` (that URL without user part and query); a check carries `notes` when it is accepted, in a downtime, unreachable through a parent or held against this run's measurement; the answer carries `links` (`alternate` = `/metrics`, `describedby` = `/health/model`, `related` = `/health/report`) and `notes` with the number of checks shown and not counted.
- On read the draft's aliases are taken: `ok` and `up` = pass, `error` and `down` = fail; any other word is no answer and never a pass.
- Warn = degraded but serving, or one failure from a fail. A warn answers HTTP 200, a fail 503.
- The agent's own answers: `/health/live` (the loop ticks), `/health/ready` (the first pass is done), `/health`, `/health/merged`, `/health/model`; `/healthz` = live; `/metrics` the check states as OpenMetrics ([metrics export](#metrics-export)); `/status` the status page when switched on ([the status page](#the-status-page)).

## The probe kinds

| Probe | What it checks | Status |
|---|---|---|
| port | something listens and completes the handshake | answers = pass, else fail |
| unit | `systemctl show`: active, not failed, not restarting in a loop | active = pass; activating or more than 5 restarts = warn; failed, inactive, unknown = fail |
| request | a real request answers correctly within the time | 2xx and the body's status word; an expected text missing = fail |
| quorum | the members voting, the margin to losing the majority | all = pass; a majority one loss closer to none = warn; no majority = fail |
| disk | free space and inodes of a file system | warn below 20 %, fail below 10 %; not measurable = warn |
| certificate | expiry, the chain and the name of an endpoint | warn at 21 days, fail at 7 or expired; not verified (chain or name) = warn against the system's store alone, fail when a CA is named (the entry's `ca_file`, the estate's bundle) |
| secret | the node-secrets inventory, stat only | present = pass; loose mode = warn; required absent = fail; present at the last pass and absent now = warn |
| digest | an estate-wide file of the declaration (op/ao `specs/install/estate-sync.yaml`, class `estate`, kind `config`): its digest on this node, then the same check of every peer | `digest:<id>` always pass (the digest is its value); `drift:<id>`: the same on every peer = pass, a peer with another digest = warn |
| backup | the newest backup file of a store (an empty file, a log, a lock, a part of one and a file dated ahead are none) | older than its schedule + 2 h = warn; none in 48 h = fail |
| token | a read-only call with the credential | 2xx = pass; 401/403 = fail; no answer = warn; expiring within 21 days = warn |
| icmp | three echo requests to a host (the system's `ping`: no raw socket, no privilege in the agent), class cheap | all answered = pass (the average round trip is the value); some lost = warn; none answered = fail; `ping` not runnable = warn |
| dns | one question over UDP to a name server (made in the agent; `server`, default the system's first `nameserver`), the record type `record` (A, AAAA, CNAME, MX, NS, PTR, SOA, SRV, TXT), class cheap | NOERROR with a record of the type = pass; `expect` not among the records, NXDOMAIN, SERVFAIL, REFUSED, no record, no answer = fail; `dnssec: true` and the server did not validate the answer (no AD flag) = warn |
| grpc | the gRPC health protocol (`grpc.health.v1.Health/Check`, `service` or the server as a whole, `tls`) through the grpc-ecosystem's `grpc_health_probe` (`helper`), class request | SERVING = pass; NOT_SERVING, no connection, the call failed = fail; the helper not installed = warn |
| plugin | a program in the Nagios plugin contract (`target` its absolute path, `args`; exit 0 OK, 1 WARNING, 2 CRITICAL, 3 UNKNOWN; the first line `TEXT | perfdata`, the long output after it), class request — OFF BY DEFAULT (`hlth.plugin.enabled`) | 0 = pass, 1 and 3 = warn, 2, another exit or no answer within the probe limit = fail; the first performance datum is the value, the data and the long output the detail; off = warn (nothing started); a program outside `hlth.plugin.dirs`, a link out of them, writable by group or others, not owned by root or the agent's account = fail (never started) |

- A plugin is the one probe that runs a program of the estate's choosing, in the agent's account: off by default (`hlth.plugin.enabled`, like Consul's `enable_local_script_checks`), allow-listed by place (`hlth.plugin.dirs`, default `/usr/local/libexec/ao-hlth-plugins`, `/usr/lib64/nagios/plugins`, `/usr/lib/nagios/plugins`), started with an empty environment (PATH, LANG), `/` as its directory, no stdin and the probe time limit. Every other probe stays read-only by construction.
- Probes never read a secret's content into a result: the secret probe stats; the token probe hands the credential to fndn-http in memory and keeps the HTTP code; a credential goes over https, or http to a loopback address, never in clear.
- The digest probe reads configuration files only; a secret of the declaration is never digested here — the operator compares secrets with `fleet/nodes/estate-sync.py check` (hashes, over ssh). Comment and blank lines of a configuration file are no drift; a generated block (`part: strip:<block>`) is each node's own. The configuration `estate: {enabled, inventory, plane}` of `hlth.yaml` switches it (on by default; no declaration installed = no check).

## The adapters

| Component | Checks | Warn | Fail |
|---|---|---|---|
| node | `disk:<path>`, `inodes:<path>`, `memory`, `load`, `failed-units`, `failed-unit:<unit>`, `md:<array>`, `time-sync` | disk < 20 %, memory < 10 %, load > 2 per CPU, clock > 0.5 s or unsynchronised, an md array resyncing or reshaping, an md array that was there and is gone (one under a new number is the same; taken apart on purpose: accept it in allow.yaml) | disk < 10 %, memory < 5 %, load > 4 per CPU, clock > 2 s, a failed unit not accepted (of the operating system: warn), an md array degraded (a member missing or faulty, also while it rebuilds) or inactive |
| node (drives) | `disk-health`, `disk-health:<device>`, `disk-health:mp:<map>` — through the node kit's read-only helper, whose answer the node publishes for the agent (`/run/ao-read/ao-blk-health-read.out`, a root unit + timer; the agent's unit keeps `NoNewPrivileges`), class request | a drive above 80 % used (NVMe wear), pending sectors, reallocated sectors grown beyond the baseline, a multipath map with fewer than two active paths; the helper not installed or refused | SMART overall assessment FAILED, an NVMe critical warning, media errors grown beyond the drive's baseline, above 100 % used, a multipath path failed |
| node (fitness) | `edac`, `thermal`, `ro-mount`, `pools`, `storage-links`, `kernel-io`, `oom`, `machine-check`, `net-errors:<card>`, `tcp-retrans`, `ib:<device>/<port>`, `gpu:<index>`, `gpu:lost` — read in the agent through fndn-hostread (the reader the workload engine's admission uses), class cheap; `node_adapter.fitness` | new corrected memory errors; thermal throttle events grown or a core under half its maximum frequency; kernel I/O errors, file system errors, NVMe timeouts or an NFS server not responding in the last 15 min (1–9); an OOM kill in the window; more than 0.1 % of a card's packets bad over the pass; more than 1 % of the TCP segments retransmitted; an InfiniBand error counter grown (symbol errors, receive errors, link integrity, buffer overruns); a GPU's retired/remapped rows pending, its PCIe link below its maximum gen or width, hardware or thermal throttling, an XID that is not fatal | a new uncorrected memory error or machine check; a local file system read-only, read from the host's mounts (`/proc/1/mountinfo`; the agent's own `/proc/self/mountinfo` when that does not read; the check names the view) (`/`, `/var`, `/home`, `/tmp`, `/srv`, the file system of AO_DATA, every disk mount but `/boot*` and images); a ZFS pool not ONLINE or a btrfs device missing; an iSCSI session not logged in, an FC port not online, an NVMe controller not live; 10 or more kernel I/O errors in 15 min; more than 1 % of a card's packets bad or a configured physical card down (a card with no address, no bond or bridge and no network profile passes as "not configured"; ports named in `hlth.net.ignore-ports`, empty by default, are never judged); more than 5 % retransmitted; an InfiniBand link downed or a port not active; a GPU's new uncorrected ECC error, a row-remap failure, a fatal XID (48, 61–64, 74, 79, 92, 94, 95, 119, 120) or a GPU off the bus |
| node (Ceph mon) | `ceph-mon-fs:<mon>` — the file system of every Ceph mon store of the node (the mount points `/var/lib/ceph/<fsid>/mon.<name>` of the mount table, or `node_adapter.ceph_mon_dirs`) and the build caches on it (`node_adapter.build_caches`); no mon store, no check | less than 35 % free (`hlth.ceph-mon.fs-warn-pct`; Ceph's own MON_DISK_LOW comes at 30 %, the mon stops at 5 %), a build cache on the same file system (named), the free space not measurable | — |
| node (build cache) | `build-cache:<dir>` — every build cache of `node_adapter.build_caches` that holds a size record (`<dir>/.ao-cache-size.json`: in `/home/ao-build` written by op/ao `fleet/nodes/install/build-cache-trim.sh` after every green upgrade, in a gate tree's `target` and `home` by the gate kit `fleet/gate/kit/cache-size.py` after every gate run and every clean; the size and the cache's expected size, build-cache-place's number); each cache once (a cache listed under two names — `/srv/aogate/target` and `~aoops/aogate/target` on ao02 — is checked under the first, by its resolved path and the names its record lists); no record, no check (the agent never walks a cache); `node_adapter.build_cache_size: false` turns it off | the size above the expected size (named with `build-cache-trim.sh plan`, for a gate tree `gate-node.sh clean`), a record that is not JSON or has no size | — |
| node (InfiniBand) | `ib-sm` — the subnet manager every active InfiniBand port sees (`sminfo` through the node kit's read-only helper `ao-ib-sm-read`, whose answer the node publishes: `/run/ao-read/ao-ib-sm-read.out`), class request; no check on a node without an active InfiniBand port | the ports see different masters; the helper not installed or refused, `sminfo` not installed | a port no subnet manager answers, an SM not in state master (0 not active, 1 discovering, 2 standby) |
| node (HSM) | `hsm` — the node's PKCS#11 token (OpenBao's auto-unseal: a Nitrokey HSM 2 through OpenSC) read WITHOUT a PIN by the node kit's read-only helper `ao-hsm-read` (`aoex-hlth show hsm --output json` as root: pcscd lets only root or an active session at the reader), whose answer the node publishes (`/run/ao-read/ao-hsm-read.out`), judged against `hsm:` of hlth.yaml (token label, serial, key labels), class request; no `hsm:` block, no check | the user PIN low (a wrong PIN since the last good login — one good login resets it), the SO PIN low, on its final try or locked, two tokens of the label; the helper not installed or its reading older than 10 min | the module does not answer, the token not there, another serial, the user PIN on its final try, locked or not initialised, an expected key label missing |
| ceph | `health`, `quorum`, `osds` | HEALTH_WARN, 2 of 3 monitors, an OSD down or out | HEALTH_ERR, no quorum, no answer |
| pg-`<formation>` | `monitor`, `primary`, `standbys`, `pooler` | a standby lagging or down, wait_primary, the monitor not answering | no primary, the pooler down |
| keycloak | `ready:<node>`, `ready` | one of three down | none ready |
| idra | `cluster` — the Raft groups (`sqlite`, `cache`) of the three nodes, from `aoex idra show raft --output json` (Hiqlite's API) | a node down, a learner, a node behind its leader by more than `idra.raft.max-lag` entries | a group without a leader, no majority of its voters answering, the groups not read (a request check: every 5 min) |
| pomerium | `entry:<node>`, `entry` | one node down | none answers |
| haproxy | `port:<addr>`, `backends`, `cert-sync` | a server down, the cert sync older than 30 min, no server behind any backend | every server down, no stats |
| wikijs | `page:<instance>`, `serving` | one instance failing | none serving |
| gui | `estate`, `daemon:<family>` | a daemon's own warn | the supervisor gone, a worker in backoff, a running daemon not live |
| gui | `accounts` | the account store (`AO_USERS_FILE`, else `$AO_DATA/ao/users.toml`) judged by user's own read-only check, the rule of `aoex usrm check accounts`: a record without a password and without a provider link, a password no hash matches, a link without its record or to a provider the identity file lacks → WARN with the names; a store that does not parse → FAIL; none, or not readable by hlth → no check (`aoex usrm bind local-account`) | — |
| gui | `accounts-store` | where the nodes hold the accounts together (`user.store.kind` = cluster): does a majority answer, since when not, does this node stand apart — no check where the accounts are files |
| gui | `accounts-in-step` — hourly, the global accounts across Keycloak and every node as their owner says (`aoex usrm check global-accounts --output json`, run as the store's owner: no session): Keycloak wins for enabled / disabled and existence, the nodes' majority for AO's own fields; where the GUI is checked and an account store is on the node; usrm not installed → no check | another field differs (roles, grants, end, second factor, documents, degree, NDA), a node does not answer, Keycloak not readable, usrm not answering | an account enabled or disabled (or there or not) differently at Keycloak and on a node — a person refused or let in on one node only (`--repair true` brings the nodes in step) |
| engines | `unit:<unit>` — the engines' own units on the node (`node_adapter.engine_units`, default ao-wfen, ao-wlen, ao-wlen-sched), on without a block: an ENABLED one has to be active; stopped by its own start condition, disabled or not installed → pass or no check | more than `hlth.unit.restart-warn` restarts, the last within 5 min | not active for more than 45 s, whatever the state (`activating (auto-restart-queued)` is no failed unit for systemd), told at once, so within two minutes; active but frozen |
| engines | `frozen-unit:<unit>` — every other unit `ao-*.service` of the node, asked for the one state no other check shows; a unit that is not frozen has no check | — | frozen in two looks in a row (a backup's write pause lasts seconds); killed while it was frozen: at once. The output names what frees it (op/ao `deploy/host/free-frozen-unit.sh <unit>`) |
| engines | `daemon:wfen`, `daemon:wlen` | the engine's own warn | not live |
| standing | `wfen:<name>` — a standing workflow `ao-wfen@<name>` (one per file `$AO_HOME/config/wfen/standing/<name>.yaml`): the newest run of the engine's journal that names the file (the engine's run record and its liveness rule) and `systemctl is-enabled`; running with a live engine, never started and not enabled, or ended well and not enabled → pass; no file, no check | the unit enabled and nothing runs: the run ended well, or the journal holds no run | the run recorded running whose engine is gone, a run that ended failed or cancelled (the step and the reason are named) |
| standing | `moni:<scope>` — moni's standing watch as its owner says (`aoex moni status standing`): running, stopping, starting → pass; stopped or not started with `moni.watch.start` manual → pass; moni not installed, or no watch ever kept a state on the node (`$AO_DATA/moni/watch*`) → no check | not started or stopped though `moni.watch.start` is auto (nothing watches), a start no workflow engine takes, moni not answering | — |
| journey | `login` | — | a hop refuses, or longer than 10 s |

- The md arrays: `/proc/mdstat`, and `mdadm --detail` where the agent may read it (root only; its `State` and `Failed Devices` can only make the check worse); the weekly scrub (`check`, `repair`) is pass, said in the output; the file system mounted from an array (its root, not the bind mounts of its subtrees — `/srv/local` on the nodes) joins the disk checks with the thresholds of `/home`.
- The Ceph mon file system: read from the mount table alone (`/var/lib/ceph` is the ceph account's, the agent never enters it); a build cache is on the mon's file system when the mount it lives on has the same device (a bind mount of the mirror counts); a cache the agent may not look into counts as there, and the mount table decides its file system. The fix is op/ao `fleet/nodes/install/build-cache-place.sh` (`plan`, then `apply` in a quiet window).
- The build cache size: from the record in the cache alone — above the record's expected size is warn and names what makes it small again (`build-cache-trim.sh plan` for the build directory, `gate-node.sh clean` for a gate tree), a record that is not JSON or has no size is warn; the expected size is build-cache-place's (`BCP_EXPECT`: 40 GB for `/home/ao-build`, 170 GB for a gate tree's target — 100 on ao03 —, 75 GB for its home), never a number of the agent's own. The agent runs as the application owner (aoadm): a gate tree inside the gate account's home (ao03: `/home/aoops/aogate`) is read only when that home lets the owner through — op/ao `fleet/nodes/install/hlth-node.sh` grants it (search only); without it the agent sees no record and has no check.
- Failed units: one of the operating system is a warning — its unit file lies under `/usr/lib/systemd`, no drop-in of this node changes it, and it is no `ao-*` unit; it does not stop the workload engine on the node. A unit that runs once and ends (`oneshot` without `RemainAfterExit`: a scan, a backup) is a red check and an alarm, and does not stop the workload engine either. Every other failed unit (AO's own, one from `/etc`, a quadlet, one changed by a drop-in in `/etc`) is fail and stops it.
- Failed units: `hlth.node.failed-units.ignore` drops units that are not AO's concern ([`configs.md`](configs.md#hlthenv--the-thresholds)); the allow-list keeps them visible as accepted.
- The trust of a certificate check: the handshake's root store and the HTTP call's CA file replace the system's store, so a named CA is handed over as one bundle of the system's store and the named files (a 0600 file of the probe, removed after it); a chain under a public CA verifies when the estate's CA is named beside it, a chain no trusted CA issued does not. The server name is verified too (a host by name, an address by address).
- The handshake of a certificate check: made in the agent (fndn-tls, the fleet's TLS provider — no `openssl` child process); the chain is read whether it verifies or not, and what does not verify is named with the code of `openssl verify` (10 expired, 18 self-signed, 20 no trusted CA issued it, 62 the name, 64 the address, 7 a CA of that name did not sign it); `starttls` takes `postgres`, `smtp`, `imap` or `pop3`, any other value fails the check naming the four.
- The GUI estate: only a RUNNING worker is probed (its `/health`, else `/healthz`); a sleeping one is pass (idle by design) and is never woken — a connect to its port would start it.
- The thresholds are the settings `hlth.*` ([`configs.md`](configs.md#hlthenv--the-thresholds)).

## The admission document

- After every cheap pass the agent writes `$AO_DATA/hlth/admission.json` (0644): `node`, `at_ms`, `status` (the worst held status of the checks of the components `node` and `certificates` about this node, allow-listed ones not counted), `findings` (each warn or fail: `check`, `status`, `reading`) and `unknown` (what could not be read: no EDAC driver, no thermal throttle counters, a kernel log this account may not read).
- The workload engine reads it before a step starts (wlen [architecture](../../../wlen/docs/md/architecture.md), every resource before a step starts): `fail` → no new step on the node, the running ones finish; `warn` → at most `wlen.health.warn-steps` steps at once; no document or one older than `wlen.health.max-age` → unknown, said — never healthy and never bad.
- `limits` holds every judged file system's free space and inodes: `value`, `fail_below` (the level below which the node takes no new work) and `near` (within `hlth.admission.headroom-points` of it). Several judged paths on one file system are one limit, the first path's; `same` names the checks of the others.
- A step held on a node is no failed run, so the agent itself tells it (it is a system unit, not a job the workload engine holds): `hlth.admission.warn` when a file system has been near the level for `hlth.admission.warn-after-minutes` (default 15; one that is clear again before that is told to nobody), `hlth.admission.fail` at once when the node takes no new work — again every `hlth.admission.remind-hours` while it lasts —, `hlth.admission.pass` when either is over ([alerts](#alerts)). What was told is kept in `state.json`: a restart of the agent tells nothing twice.
- moni's platform watch reads the same document: `node-admission-refused`, `node-admission-near@<check>`, `node-admission-unknown`.
- A reading that is not there gives no check and stands in `unknown`; the fitness checks off (`node_adapter.fitness: false`) say so there.
- `AO_HLTH_HOST_ROOT` points the fitness reader at a fake `/proc` and `/sys` tree (tests).

## Intervals by cost

- cheap — units, disks, ports, echo requests, DNS questions, quorum, secrets, the estate-wide files' digests, the peers and the drift against them: every 60 s.
- request — Keycloak, Pomerium, Wiki.js, the GUI daemons, the engines, the standing runs, the journeys, the gRPC health calls: every 5 min.
- hourly — certificates, backups, tokens, the global accounts in step on every node: every hour.

## Hold against flapping

- A status is published after it held: 2 runs in a row to get worse, 3 to recover; the first observation is published at once.
- A check no longer reported (a unit no longer failed) recovers like any other and then leaves the state.
- When the place itself could not be looked at (systemctl, `/proc/mdstat`, the mount table, a formation's monitor, a provider that cannot be reached or refuses the login, moni's grid), its missing checks do not recover: each keeps its status and says since when it was not looked at.
- A command that does not end within its limit is ended with every process it started; a file system that does not answer within the probe's limit is "not measurable" and is not asked again while the first question waits.

## Every node checks everyone

- Each agent asks every peer's `/health` each cheap interval and keeps its last answer; `/health/merged` is the estate as this node sees it.
- An agent not heard for 3 intervals is `hlth:agent:<node>` fail, reported by every other agent. An answer counts as heard only when the time of its last pass moved: an agent whose checks hang goes on answering what it knew.
- Plain probes with `remote: true` run against every peer.

## Known and accepted

- The allow-list ([`configs.md`](configs.md#allowyaml--known-and-accepted)): a covered check is shown with its reason, owner and review date and not counted; an expired entry is a finding of its own.

## Scheduled downtimes

- Planned work: a check a downtime covers is shown "in downtime <id> (<source>) until <end>: <comment>", not counted in the roll-up, raises no alert, and its time is left out of the availability.
- The windows: `downtimes:` of `hlth.yaml` (`id`, `checks` a glob over `<component>:<check>`, `node` the node the check is about, `from`, `to` (RFC 3339, `to` exclusive), `every` once · daily · weekly, `until`, `comment`), and moni's maintenance windows (`$AO_HOME/config/moni/maintenance.yaml`, kept by `aoex moni create|delete maintenance-window`) whose `asset_prefix` is `hlth:<glob>` (`hlth:<node>/<glob>` for one node) or `node:<name>` (every check about that node); `maintenance: {moni: false}` stops reading moni's.
- A check that goes into a downtime while it warns or fails resolves its open alert; the ledger line says so (`suppressed`): the failure is ended, but it is no recovery (no MTTR).
- A check that comes out of its downtime still warning or failing is raised then, like a first observation.
- `aoex hlth check` marks the checks a window covers now; the admission document is not changed by a downtime (an unfit node takes no new work, planned or not).

## Dependencies that suppress

- A check whose parent fails is shown "unreachable through <parent>": not counted in the roll-up, its alert held, its time not in the availability — one cause pages once, through the parent.
- Derived parents: a check about a peer node depends on that peer's agent (`<peer>/hlth:agent:<peer>`); a provider's check on its reach (`<provider>/provider:reach`). The merged view marks a peer's checks behind its silent agent the same way.
- Declared parents: `dependencies: [{child, parent}]` of `hlth.yaml` — `child` a glob over the check's key, `parent` a check's key (`ceph:health`, `pg-default:primary`).
- Only a parent that fails suppresses (a warn is degraded but serving); a child that passes is never marked; a check never depends on itself.
- A child still warning or failing when its parent recovers is raised then, like a first observation; a child that goes quiet while its alert is open has it resolved.

## The roll-up model

- check → component → service → offer → estate; rules, not averages; the deciding check is named at every level.
- A service declares its rule over its members (the nodes or instances its checks are about): `worst` — as bad as its worst member; `members` — any one of N down = warn, none ready = fail (Keycloak, Pomerium, Wiki.js); `quorum` — all = pass, a majority = warn, none = fail.
- An offer is as healthy as the worst service it needs; the estate as its worst offer.
- The model is derived, not hand-kept: the platform services from the adapters switched on (`hlth.yaml`); a service `family:<f>` per installed family (its install stamp `$AO_HOME/<f>/.install-stamp`, the fleet's one installed rule; `ao` too) holding its GUI daemon and the node secrets its family reads (the node-secrets inventory); the offers from the capability catalogue (`ao/specs/catalogs/capabilities.yaml`), each needing the login path (nodes, secrets, the login database, Keycloak, Pomerium, HAProxy, certificates, the GUI estate, the engines) and its families' installed substrates (`ao/specs/deploy/substrate-usage.yaml`); the offer `platform` holds every platform service and the families no offer names.
- A check no service names joins the service `other` — nothing is lost.

## The login journey

- Off by default (`journeys.login.enabled`). The probe account (default `probe`, the least-privilege viewer) logs in through the public entry: GET the entry (HAProxy → Pomerium → the Keycloak login form), POST the form, follow to the GUI; the GUI page must contain its expected text.
- It fails naming the hop: the entry not answering (HAProxy), a 5xx, no login form (Pomerium), the login refused (Keycloak), the GUI not opened, or the walk longer than 10 s.
- The walk is made in the agent (fndn-http's session: followed redirects, a cookie jar in memory — no `curl` child process, no file): the password is read from its file (0600) for the POST only and goes to the login form's host alone, a redirect continues without it; no object is written.
- The entry is `https`, or `http` on a loopback address: the journey fails before it asks anything where the password would travel in the clear, and at a redirect that leads from `https` to plain `http`.

## Declared journeys

- `journeys.list` of `hlth.yaml`: each journey a walk of HTTP steps, a check `journey:<name>` in the class request (every 5 min).
- A step: `method` (GET, POST, HEAD), `url` (absolute, or relative to the page before), `form` (POST), `expect` (text the answer must contain), `status` (the code expected; default any 2xx), `limit_ms` (this hop's time); the journey's `limit_s` (default 30 s), `ca_file`, `secret_file`.
- The walk shares one cookie jar, follows redirects and is made in the agent (fndn-http's session; no child process, no file).
- The verdict names the step: no answer, another code, the text missing = fail; a hop slower than its limit = warn; the walk longer than its limit = fail. The value is the walk's time, the detail one line per step (code, ms, URL).
- `{secret}` in a form value is the content of `secret_file` (relative to `$AO_HOME`, 0600), read for the walk only, never in the check; a journey with a secret goes over https or http to a loopback address — before anything is asked otherwise. A journey without one may read plain http (a status page on the node network).

## Provider health

- The providers: every connection of the estate (prvd's connection files, shared and each family's own) and the providers `hlth.yaml` declares (`providers.list`), each named `<type>/<name>` ([`configs.md`](configs.md#providers--provider-health)).
- Each is placed by prvd's catalogue: the provider whose parts name the connection type, its class and subclass; a type no provider names stands in the class `other`.
- The checks of a provider (component `provider`, about = the provider):

| Check | What it checks | Pass | Warn | Fail |
|---|---|---|---|---|
| `reach` | the endpoint completes the TCP handshake | answers | no endpoint configured | does not answer |
| `tls` | an https endpoint's certificate (as `certificate`) | — | 21 days, not verified against the system's store alone | 7 days, expired, not verified against a named CA (the connection's `ca_file`, the estate's bundle) |
| `login` | a read-only call with the credentials (ServiceNow `sys_properties`, Vault `lookup-self`, GitLab `/api/v4/user`, Kubernetes `/api`, a declared `login`; else a GET of the endpoint with its token or user and password) | 2xx, 3xx | another code: not decided | 401, 403, no answer, the credential does not resolve, the endpoint not reached |
| `login` (no call) | the secret references resolve | they resolve; no credentials configured | — | one does not resolve |
| `signal` | the provider's own health: its health readings in moni's grid (`*.health*`, `api.up` — written there by obsv's API collectors) | ok, info | warning, unknown | critical |
| `assets` | moni's current state of the provider's assets (the signal readings left out) | all ok | a warning, an unknown | a critical |

- A provider that AO cannot reach or log in to fails, whatever moni says; provider health summarises moni per provider, it never runs moni's checks again.
- A provider is as healthy as its worst check (the root cause decides among equals: reach, login, tls, signal, assets); a subclass as its worst provider, a class as its worst subclass, the scope as its worst class.
- The sources stand beside the classes: `providers:registry` (a connection file that does not read, a missing catalogue: warn) and `providers:moni` (moni's grid not read: warn; moni not installed: no check).
- Nothing registered: no provider check at all.
- The providers run in the class `request` (every 5 min) on the node `providers.node` names (empty: every node; the merged view counts a provider's check once).
- No secret's value is ever in a check: a credential is read into memory for the call and handed to fndn-http in-process.

### orcharhino, Satellite, Foreman with Katello

- A provider of connection type `katello` adds the product's own checks, read-only, once its `login` passes ([`orcharhino-health.md`](orcharhino-health.md)):

| Check | What it checks | Pass | Warn | Fail |
|---|---|---|---|---|
| `status` | `GET /api/status` | `result: ok` | — | another result, no answer |
| `ping:<service>` | `GET /api/ping`: Foreman's database and cache, each Katello service it names (candlepin, candlepin_auth, candlepin_events, foreman_tasks, katello_events, katello_agent, pulp3, pulp3_content) | `ok` | another word, an empty entry, no answer | `FAIL`, the database not active |
| `pulp:workers` · `pulp:content-apps` | `GET /pulp/api/v3/status/` online workers, content apps | one or more | the list missing | none |
| `pulp:database` · `pulp:redis` | Pulp's connections | connected | Redis not connected | the database not connected |
| `pulp:storage` | Pulp's storage free (the disk thresholds) | above 20 % | 20 % | 10 % |
| `candlepin` | `GET /rhsm/status` (Candlepin's status through Katello) | `result: true`, mode NORMAL | — | another mode (SUSPEND), result not true, no answer |
| `tasks:paused` | paused foreman-tasks | none | one | 5 (`hlth.foreman.task-paused-fail`) |
| `tasks:long-running` | running tasks started longer ago than 6 h (`hlth.foreman.task-running-warn-hours`) | none | one or more | — |
| `tasks:errors` | tasks ended in error within 24 h, any kind | none | one or more | — |
| `tasks:content-errors` | repository sync, content view publish and promote, capsule sync ended in error within 24 h | none | 1 (`hlth.foreman.task-errors-warn`) | 5 (`hlth.foreman.task-errors-fail`) |
| `manifest:<org>` | the earliest end of the organization's manifest subscriptions (those from upstream) | more than 30 days | 30 days (`hlth.foreman.manifest-warn-days`), no manifest imported | 7 days (`hlth.foreman.manifest-fail-days`) |
| `proxies` | `GET /api/smart_proxies` | read | not read | — |
| `proxy:<name>:reach` · `proxy:<name>:tls` | a smart proxy's URL: the TCP and the TLS handshake (as `tls`) | answers; more than 21 days | no URL; 21 days | does not answer; 7 days |
| `proxy:<name>:features` | the proxy's features | one or more | none | — |
| `proxy:<name>:sync` | a content proxy's (capsule's) `GET /katello/api/capsules/:id/content/sync` | synced within 48 h, a sync running; not applicable — the proxy does not mirror content (Katello refuses the call: "…Pulpcore feature with mirror=true") | never synced, older than 48 h (`hlth.foreman.capsule-sync-warn-hours`), another refusal | failed sync tasks |

- An answer that does not come is warn (the product may be well; AO cannot tell), except `status` and `candlepin` (fail).
- The roll-up below the provider: the server (its checks) and under it one node per smart proxy; a proxy's worst check carries its reason up to the server and to "orcharhino <name>"; the server's own check decides among equals; `explain` walks provider › server › proxy › check.

## Reporting: the ledger

- The agent appends every published change of a check to `$AO_DATA/hlth/ledger.jsonl`: `{at, scope, key, group, from, to}` — `group` the AO service (`ceph`, `family:moni`) or the provider class (`itsm`, `database`); a first observation that passes is not written. Lines older than 400 days go at the agent's start.
- `aoex hlth report` and `/health/report?scope=&period=` read it: per scope and per group the availability (the share of the time an agent looked without a fail — a warn is degraded but serving, a scheduled downtime is not counted), the failures (changes to fail), the MTTR (fail → recovery, over the recovered failures) and the downtime; then the failures, newest first.
- The time an agent looked is kept beside the ledger (`watched.json`, spans; a gap of more than 3 cheap intervals ends one). The time without an agent is in no figure, and the report says how much of the period was measured (`measured_pct`).
- Each agent keeps the ledger of what it published; the node that probes the providers holds provider health's.

## Metrics export

- The agent answers `/metrics` (also `/health/metrics`) in the OpenMetrics text format (`application/openmetrics-text; version=1.0.0`): this node's checks; `/metrics?view=merged` the estate as this node sees it.
- Series: `hlth_status` (the answer's status, 0 pass, 1 warn, 2 fail), `hlth_checks` (checks per status), and per check `hlth_check_status` (the held status), `hlth_check_observed` (the observed value when it is a number, its unit a label), `hlth_check_held` (1 while the hold keeps another status than measured), `hlth_check_accepted` (1 when the allow-list covers it).
- Labels per check: `key`, `component`, `check`, `node` (who measured), `about`, `scope` (`ao`, `provider`), `probe` (the kind). No output text and no detail: nothing a health answer does not already carry in its status and observedValue.
- A Prometheus server, an OpenTelemetry collector's Prometheus receiver or obsv's scrape reads it from the agent's port (7899, the node network).

### OTLP push

- Off by default. With `hlth.otlp.endpoint` set, the agent pushes the same series itself after every cheap pass: one OTLP/HTTP request (JSON encoding) to the receiver's metrics URL — obsv's intake or an OpenTelemetry collector.
- The resource is `service.name` `hlth`, `service.instance.id` the answer's service (`hlth@<node>`), `service.version` the release; every series is a gauge, one data point per check with the labels of `/metrics` as attributes, stamped with the answer's time.
- `hlth.otlp.token` names the bearer token by reference; the agent resolves it for each push and keeps it nowhere.
- A push runs on its own thread with a limit of 10 s; one push at a time — a receiver slower than the interval skips a push.
- A failing push is said once in the agent's journal (`hlth: the OTLP push failed — …`), the recovery once; the checks, the alerts and `/metrics` do not depend on it.
- `http` is accepted to a loopback address only; a URL with credentials in it is refused.

## The status page

- Off by default (`status_page: {enabled, title}` of `hlth.yaml`); switched on, the agent answers `/status` (HTML, no script, refreshing every 60 s) and `/status.json`; off, both answer 404.
- It shows AO health only: the estate's headline (all operational, some degraded, some down), each offer by its title (the capability catalogue's) operational · degraded · outage, "planned maintenance" where a scheduled downtime covers some of its checks now, and the time of the answer.
- No internal names: no node, no check key, no probe target, no output text. Provider health (it names the estate's customers' and suppliers' systems) is never on the page.
- The agent's port is on the node network; showing the page beyond it, without sign-in, is the estate's own decision (the public entry's route).

## Several estates

`aoex hlth list estates` shows the estates `hlth.yaml` names under `estates` in one view: the state of each and the offers that do not run.

- It reads each estate's own status page (`/status.json`), which that estate switches on; nothing else of the other estate is read, and nothing is changed.
- All are asked at once. One that does not answer, or answers something else, is "not known" with the reason, never up and never down.
- Exit 0 every estate is operational, 1 one is degraded or not known, 2 one has an outage, 3 no estate is named.

## An action when a check fails

`actions` of `hlth.yaml` names programs of the estate that run when a check changes; there are none by default.

    actions:
    - {name: restart-search, check: "svc:search", run: [aoex, hlth, restart, service, --service, search]}

- The program runs when the change is published: after the hold against flapping, and never for a check that a downtime covers, that a person stopped or whose parent fails.
- It runs under the agent's account on the node whose agent made the check; a check every node makes acts on every node.
- `AO_HLTH_CHECK`, `AO_HLTH_STATUS`, `AO_HLTH_TITLE` and `AO_HLTH_OUTPUT` tell it what happened.
- It runs at most `most` times in 24 hours for one check, then it is held back and a person has to look; the count outlives the agent.
- At `limit` it is ended with everything it started. The actions of a node run one after the other.
- Every run is a line of `actions.jsonl` in the agent's state directory and of its journal; the alert is sent as without an action.

## Alerts

- A published change is an event through ntfr, one set per scope: `hlth.ao.check.fail` (critical), `hlth.ao.check.warn` (warning), `hlth.ao.check.pass` (the recovery, a resolution), and the same for `hlth.provider.check.*`.
- Labels: `scope`, `component`, `check`; AO's `node`; a provider's `provider`, `class`, `subclass`. Dedup key `hlth.<scope>:<about>:<key>`; the probe, the value and the reporter as fields.
- A change between warn and fail resolves the open alert and raises the new one.
- ntfr's shipped route `hlth-alertmanager` takes both scopes to every `alertmanager` channel of the central file. Routes in hlth's `notify.toml` send each scope its own way ([`configs.md`](configs.md#notifications)).
- `hlth.admission.fail` (critical), `hlth.admission.warn` (warning) and `hlth.admission.pass` (a resolution) say that the node takes no new work, or is near it; dedup key `hlth.admission:<node>:<admission or the check>`. ntfr's shipped route `hlth-admission` sends them to every channel of the central file, whatever its kind; by mail only the critical one and its end, at most one mail per cause and hour. An hour after its first news the agent has the notifier send what waited (`aoex ntfr deliver digests`).
- An event that goes to no channel is one line on stderr (the unit's journal).
- The hourly check `hlth:alert-path` asks the notifier, without sending, where this node's `hlth.admission.fail` would go: no channel or no notifier is warn. With `AO_HLTH_NOTIFY=off` there is no such check.
- A missing or slow notifier never slows a probe (a 5 s limit, one line on stderr).
- A notice is a file of `$AO_DATA/hlth/notices` until the notifier took it: what a channel did not take is sent again after 1, 4, 9 … at most 60 minutes, for 24 hours, under the same message id (a channel that has it gets it once). The recovery of a check waits for its alert; the news of other checks does not. One given up after 24 hours is one line on stderr (`LOST`).
