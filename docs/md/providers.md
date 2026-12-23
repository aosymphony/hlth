---
kind: reference
topic: providers
---

# HLTH providers

*The health family uses no provider and keeps no provider catalogue (no `specs/provision/providers.yaml`). Its adapters read the native signals of the services AO runs ([`checks.md`](checks.md#the-adapters)); the endpoints are the estate's `hlth.yaml`.*

- The outside products whose health hlth reads are declared in one manifest part per product: `specs/providers/<provider>.yaml`, over the points `hlth.adapter` and `hlth.provider-probe` of `specs/extension-points.yaml`.
- Both are written by `scripts/gen-providers.py` and checked by `aoex prvd check`; the family's Providers window shows them by class.

## Where its inputs come from

- The node: `/proc`, `statvfs`, `systemctl`, `chronyc`.
- The services: `ceph`, `dmg`, `pg_autoctl` status calls; GETs of Keycloak, Pomerium, HAProxy's stats, Wiki.js, the GUI daemons, the engines.
- The GUI estate: the supervisor's state file `$AO_DATA/state/fgui/estate/estate.json` (a sleeping worker is never woken).
- The account store `$AO_DATA/ao/users.toml`: its person records' names, whether each has a password or a provider link (no hash is read out).
- The secrets: the node-secrets inventory of family ao (`ao/specs/install/node-secrets.yaml`), stat only.
- The model: family ao's capability catalogue, substrate usage and the installed families ([`checks.md`](checks.md#the-roll-up-model)).

## What each part is proven against

- Live (`state: live`, the versions marked tested): the scenarios start the real product in rootless podman on the loopback (`specs/test/cli/fixtures/live/products.sh`) and remove it at the end; without podman or an image they SKIP.
- `keycloak`, `pomerium`, `haproxy`, `wikijs`: scenario `login-path-live` — Keycloak 26.8, Wiki.js 2.5 (its setup finalized), Pomerium 0.33 in front of that Wiki.js, HAProxy 3.2 in front of Keycloak with one dead server; Keycloak stopped fails its readiness and HAProxy's backends.
- `ceph`: scenario `ceph-live` — a Ceph 19.2 cluster of one monitor, one manager and two OSDs on memstore in one container; an OSD stopped warns with Ceph's reason (OSD_DOWN), the monitor stopped fails every call.
- `postgresql` (adapter `formations`): scenario `formation-live` — a pg_auto_failover 2.2 formation of a monitor and two PostgreSQL 18 nodes; the standby stopped warns (wait_primary), the monitor stopped warns.
- `hashicorp-vault`, `kubernetes` (provider health): scenario `providers-live` — HashiCorp Vault 1.20 in dev mode and a Kubernetes 1.31 API server (k3s, no agent); the token accepted, a wrong one refused by the product, TLS read against the cluster's CA, Vault stopped fails on reach.
- `gitlab` (provider health): scenario `gitlab-live` — GitLab CE 18.5 (Omnibus, some minutes to start), a read_api token of root accepted, a wrong one refused.
- `katello`: live against a Foreman 5.0.1 + Katello 5.0.1 server ([`orcharhino-health.md`](orcharhino-health.md)).
- Partial (proven against recorded answers or a stand-in only): `linux` (the drives' SMART / NVMe health, multipath, InfiniBand and md arrays need the hardware), `servicenow` (SaaS).
- The recorded run on real hardware: `scripts/live-hw-record.sh` on an AO node (read-only: the raw readings beside `aoex hlth check --component node`, a verdict per hardware family in `summary.md`), scenario `live-hw` (only with `AO_HLTH_LIVE_HW=1`, the operator's go; else SKIP); `linux` is live once a reviewed record of every node is kept.
