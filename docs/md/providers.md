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
