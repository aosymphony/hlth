---
kind: reference
topic: configs
---

# HLTH configuration

*Three files under `$AO_HOME/config/hlth/`, each optional. Secrets never go into them: a token stays in its env file, the probe account's password in its own file.*

## hlth.yaml — what is checked

- Without it: the node (disks `/`, `/home`, `/dat`, memory, load, failed units, time) and the secrets inventory.
- The full form, every block optional: [`specs/example/hlth.yaml`](../../specs/example/hlth.yaml).

| Key | What it switches on |
|---|---|
| `node` | this node's name (default: the short host name) |
| `listen` | the agent's address (default `0.0.0.0:7899`) |
| `peers` | the other nodes' agents (`name=host:port`) — each is asked every cheap interval |
| `node_adapter` | `disks`, `failed_units`, `time_sync`; `enabled: false` leaves the node out |
| `ceph` | `ceph health`, the monitor quorum, the OSDs (`command`: the prefix, e.g. `cephadm shell -- ceph`) |
| `daos` | the server and agent units, the pools' usage (`dmg pool query`), the dfuse mounts |
| `formations` | each pg_auto_failover formation (`default`, `apps`): monitor, primary, standbys, pooler |
| `keycloak` | every node's `/health/ready` |
| `pomerium` | every node's entry |
| `haproxy` | the entry ports, the stats CSV, the certificate sync's age |
| `wikijs` | a page read through each instance's pool |
| `gui` | the GUI estate: running workers probed, sleeping ones never woken; `urls` for daemons outside the estate |
| `engines` | the engines' health answers (`wfen=http://127.0.0.1:7701`, `wlen=http://127.0.0.1:7402`) |
| `certificates` | TLS endpoints (`endpoint`, `servername`, `ca_file`, `starttls`) and PEM files (`file`) |
| `secrets` | the node-secrets inventory (`inventory`: default the installed ao family's) |
| `backups` | each store's backup directory and schedule |
| `tokens` | a read-only URL each external credential must be accepted at; the credential named by its env file and variable |
| `probes` | plain probes: `port`, `unit`, `request`; `remote: true` runs them against every peer (`{node}` in the target) |
| `journeys.login` | the login journey (off by default): `url`, `account` (default `probe`), `password_file` (default `config/hlth/probe.password`) |

## hlth.env — the thresholds

- The settings `hlth.*` (group resources, store env-file), listed and changed like every family's settings: the Configuration window, or the cfgs family's `help` and `set kv` (`set kv hlth.disk.warn-pct 25`).
- The defaults are the check catalogue's ([`checks.md`](checks.md#the-check-catalogue)); a fail level looser than its warn level is refused (HLTH1002E).
- A change applies at the next command and after a restart of `ao-hlth.service`.

## allow.yaml — known and accepted

- One list per estate: `accepted: [{component, check, reason, owner, review, node}]`; `check` is a glob, `node` optional.
- A covered check is shown with its reason and not counted; an entry past its review date covers nothing and is a finding (`hlth:allow:<component>/<check>`, warn).
- Without the file the shipped list applies: [`specs/configs/allow.yaml`](../../specs/configs/allow.yaml) (`pmlogger_farm`, `yggdrasil` on the nodes).

## Notifications

- Every published change is an event (`hlth.check.fail`, `hlth.check.warn`, `hlth.check.pass` resolving) through ntfr; ntfr's shipped route `hlth-alertmanager` sends them to every `alertmanager` channel of the central file.
- `$AO_HOME/config/hlth/notify.toml` holds hlth's own routes (ntfr's family layer); `AO_HLTH_NOTIFY=off` switches the events off.
