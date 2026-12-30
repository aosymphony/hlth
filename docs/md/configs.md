---
kind: reference
topic: configs
---

# HLTH configuration

*Three files under `$AO_HOME/config/hlth/`, each optional. Secrets never go into them: a token stays in its env file, the probe account's password in its own file.*

## hlth.yaml — what is checked

- Without it: the node (disks `/`, `/home`, `/dat` and the file system of every md array, the md arrays, memory, load, failed units, time) and the secrets inventory.
- The full form, every block optional: [`specs/example/hlth.yaml`](../../specs/example/hlth.yaml).

| Key | What it switches on |
|---|---|
| `node` | this node's name (default: the short host name) |
| `listen` | the agent's address (default `0.0.0.0:7899`) |
| `peers` | the other nodes' agents (`name=host:port`) — each is asked every cheap interval |
| `node_adapter` | `disks`, `failed_units`, `time_sync`, `md` (the software RAID arrays of `/proc/mdstat`; `mdstat`: where they are read, a recorded copy for a test), `fitness` (default on: the node's fitness for new work — EDAC, thermal throttling, read-only mounts, pools, storage links, kernel I/O errors, network errors and retransmits, InfiniBand, GPUs — and the admission document `$AO_DATA/hlth/admission.json`, [checks](checks.md#the-admission-document)), `disk_health` (default on: the drives' SMART / NVMe health and multipath paths, check `disk-health`) and `disk_health_helper` (default `/usr/local/libexec/ao-blk-health-read`, installed by the node kit's `fleet/nodes/install/blk-health-ro.sh` with the root unit + timer that publish its answer), `ib_sm` (default on: the InfiniBand subnet manager the node's active InfiniBand ports see, check `ib-sm`; no such port, no check), `ib_sm_helper` (default `/usr/local/libexec/ao-ib-sm-read`, installed by the kit's `fleet/nodes/install/ib-sm-ro.sh` with its publishing unit + timer), `ib_sm_sysfs` (default `/sys/class/infiniband`), `ceph_mon` (default on: check `ceph-mon-fs:<mon>`; `ceph_mon_dirs`: the mon stores, default the mount points `/var/lib/ceph/<fsid>/mon.<name>` of the mount table; `build_caches`: the build caches that must not share the mon's file system, default `/home/ao-build`, `/srv/aogate/target`, `/srv/aogate/home`, `/home/aoops/aogate/target`, `/home/aoops/aogate/home`; `build_cache_size` (default on: check `build-cache:<dir>` for each of `build_caches` that holds a size record, `.ao-cache-size.json` — the trim's in the build directory, the gate kit's in a gate tree's target and home; each cache once; no record, no check); `mountinfo`: where the mount table is read, default `/proc/self/mountinfo`, a recorded copy for a test) and `readings` (default `/run/ao-read`: where the node publishes the helpers' answers — the agent reads them there and needs no privilege; as root it runs the helper itself, a login shell may still use `sudo -n`); `enabled: false` leaves the node out |
| `ceph` | `ceph health`, the monitor quorum, the OSDs (`command`: the prefix, e.g. `cephadm shell -- ceph`) |
| `formations` | each pg_auto_failover formation (`default`, `apps`): monitor, primary, standbys, pooler |
| `keycloak` | every node's `/health/ready` |
| `idra` | the Raft groups of idra's three nodes (Rauthy's Hiqlite store), as `aoex idra show raft --output json` gives them — `command`: another command that prints that JSON |
| `pomerium` | every node's entry |
| `haproxy` | the entry ports, the stats CSV, the certificate sync's age |
| `wikijs` | a page read through each instance's pool: `urls` (`name=url` of every instance), `page` (default `/`; `{host}` = the instance URL's host — Wiki.js 3: `/_api/sites/{host}`), `expect` (default `<title>`; Wiki.js 3: `"hostname"`) |
| `gui` | the GUI estate: running workers probed, sleeping ones never woken; `urls` for daemons outside the estate; the account store's records (`accounts`: names only, never a hash) |
| `engines` | the engines' health answers (`wfen=http://127.0.0.1:7701`, `wlen=http://127.0.0.1:7402`) |
| `standing` | the standing runs, the daemons without a server — on without the block: `wfen` (the standing workflows `ao-wfen@<name>`, one per file in `wfen_dir`, default `$AO_HOME/config/wfen/standing`, judged from the engine's `journal`, default `$AO_DATA/wfen/journal`) and `moni` (moni's standing watch, as `aoex moni status standing` says); `{wfen: false, moni: false}` switches them off |
| `certificates` | TLS endpoints (`endpoint`, `servername`, `ca_file`, `starttls`: `postgres`, `smtp`, `imap` or `pop3`) and PEM files (`file`); an endpoint's chain is verified against the system's store, its `ca_file` and the estate's bundle (`hlth.tls.ca-bundle`), and the certificate must name `servername` |
| `hsm` | the node's PKCS#11 token, check `hsm` (absent: no check): `token_label` (as the module shows it — `pkcs11-tool -L` / `aoex hlth show hsm`; OpenBao's kit: `ao-unseal`; empty: any initialised token), `serial` (empty: any), `key_labels` (objects visible without a login that must be there; OpenBao's kit: `ao-openbao-unseal`), `helper` (default `/usr/local/libexec/ao-hsm-read`, installed by the node kit's `fleet/nodes/install/hsm-ro.sh` with the root unit + timer that publish its answer in `readings`) |
| `secrets` | the node-secrets inventory (`inventory`: default the installed ao family's) |
| `estate` | the estate-wide files compared with the peers (`enabled`, default on; `inventory`: default the installed ao family's `specs/install/estate-sync.yaml`; `plane`: the estate store, default `$AO_DATA/cephfs/estate`) — a drift is a warn ([checks](checks.md)) |
| `backups` | each store's backup directory and schedule |
| `tokens` | a read-only URL each external credential must be accepted at; the credential named by its env file and variable — `<VAR>=value`, or `<VAR>_ref=safe://…` (what `aoex safe move secrets` writes) read through safe's resolver for the probe only; both, or a reference that cannot be read, fail the probe with the why |
| `probes` | plain probes: `port`, `unit`, `request` (`expect`: text the body must contain), `icmp` (a host), `dns` (a name; `server`, `record`, `expect`, `dnssec`), `grpc` (`host:port`; `service`, `tls`, `helper`), `plugin` (the program's absolute path; `args` — off by default, setting `hlth.plugin.enabled`) — [checks](checks.md#the-probe-kinds); `remote: true` runs them against every peer (`{node}` in the target) |
| `journeys.login` | the login journey (off by default): `url`, `account` (default `probe`), `password_file` (default `config/hlth/probe.password`) |
| `journeys.list` | declared journeys: `name`, `enabled` (default on), `steps` (`name`, `method`, `url`, `form`, `expect`, `status`, `limit_ms`), `limit_s`, `secret_file`, `ca_file` — [checks](checks.md#declared-journeys) |
| `providers` | provider health (on by default; nothing registered = nothing reported) — see below |
| `downtimes` | scheduled downtimes: `id`, `checks` (glob over `<component>:<check>`, default `*`), `node`, `from`, `to`, `every` (once · daily · weekly), `until`, `comment` — [checks](checks.md#scheduled-downtimes) |
| `dependencies` | declared parents: `child` (a glob over the check's key), `parent` (a check's key) — a child of a failing parent is unreachable, not counted, its alert held ([checks](checks.md#dependencies-that-suppress)) |
| `status_page` | the read-only status page (off by default): `enabled`, `title` (default `Status`) — `/status`, `/status.json` of the agent ([checks](checks.md#the-status-page)) |
| `estates` | other estates shown in one view by `aoex hlth list estates`: `name`, `url` (the address in front of the estate's status page; `/status.json` is added), `ca_file`, and for a front door that wants a token `env_file` with `token_var` as under `tokens` — [checks](checks.md#several-estates) |
| `actions` | programs run when a check changes, none by default: `name`, `check` (glob over `<component>:<check>`), `on` (`fail`, the default, `warn` or `pass`), `run` (the program and its parameters, one word each, no shell), `limit` (seconds, default 60), `most` (runs in 24 hours for one check, default 3) — [checks](checks.md#an-action-when-a-check-fails) |
| `maintenance` | `moni` (default on: moni's maintenance windows with a prefix `hlth:<glob>` or `node:<name>` are downtimes too), `file` (default moni's `$AO_HOME/config/moni/maintenance.yaml`) |

### `providers:` — provider health

| Key | Default | What it does |
|---|---|---|
| `enabled` | `true` | provider health on or off |
| `node` | empty = every node | the node whose agent probes the providers; the install names one so a provider is asked once |
| `catalogue` | `$AO_HOME/prvd/specs/catalogs/providers.yaml` | prvd's catalogue: the classes, their subclasses, each provider's class and connection types |
| `connections` | `true` | read the estate's prvd connections as the families find them (prvd's resolver): `$AO_HOME/config/connections/<type>/<name>.yaml` (`AO_CONNECTIONS_DIR`) and the legacy directories of prvd's connection types, then each family's `$AO_HOME/config/<family>/connections/…`; a family's own connection of a shared one's name is the one that family uses, probed as `<type>/<name>@<family>` |
| `moni.file` · `moni.command` · `moni.off` | `aoex-moni list assets --output json` | moni's status grid: the provider's own health readings and its assets' state |
| `list` | none | providers declared here, or overrides of a connection's by its id: `id`, `provider`, `title`, `class`, `subclass`, `url`, `login` (`path`, `auth` basic · bearer · header:<Name> · none, `user`, `secret` env: · file: · vault: · credential: · safe://), `assets` (moni identity prefixes), `ca_file` |

- A provider's endpoint is its connection's `url`, `instance_url`, `address`, `endpoint`, `base_url`, `api_url`, `server` or `host` (+ `port`).
- Its credentials are its connection's secret references (`<field>_file`, `<field>_env`, `<field>_ref`), resolved through the fleet's one grammar (`fndn_prim::secret`): a `file:` of mode 0600 or stricter, no symlink; `safe://` and `vault:` read through safe's resolver (`aoex-safe resolve ref … --family hlth`), once per process.
- A provider's assets in moni are its `assets` prefixes, else the assets whose name (after `#`) begins with the connection's name or its host.
- An orcharhino, Red Hat Satellite or Foreman with Katello is a connection of prvd's type `katello` (`$AO_HOME/config/connections/katello/<name>.yaml`): `url`, `flavour` (orcharhino · satellite · foreman, the title), `user` and `password_file|_env|_ref` (a read-only user's password or personal access token), `ca_file` (the server's CA, e.g. the Katello CA), `organizations` (the organizations whose manifests are checked; empty = every one) — [`orcharhino-health.md`](orcharhino-health.md).

## hlth.env — the thresholds

- The settings `hlth.*` (groups resources, integration and security, store env-file), listed and changed like every family's settings: the Configuration window, or the cfgs family's `help` and `set kv` (`set kv hlth.disk.warn-pct 25`).
- The defaults are those of the probe kinds ([`checks.md`](checks.md#the-probe-kinds)); a fail level looser than its warn level is refused (HLTH1002E).
- A change applies at the next command and after a restart of `ao-hlth.service`.
- `$AO_DATA/hlth/disk-health.json` is the drives' baseline (media errors and reallocated sectors per serial number, recorded at a drive's first reading, never raised by a run): deleting a drive's entry acknowledges a growth — the next run records the drive anew.
- Five settings are not thresholds:

| Setting | Default | What it does |
|---|---|---|
| `hlth.node.failed-units.ignore` (`AO_HLTH_NODE_FAILED_UNITS_IGNORE`) | `none` | failed units that are not AO's concern, separated by commas or blanks, `*` `?` glob: no check `failed-unit:<unit>`, only named in `failed-units`; `none` = every failed unit reported |
| `hlth.net.ignore-ports` (`AO_HLTH_NET_IGNORE_PORTS`) | `none` (empty by default) | physical network ports, separated by commas or blanks, that are never judged for carrier or errors: a passing check `net-errors:<port>` says so; a down port that is not configured needs no entry |
| `hlth.tls.ca-bundle` (`AO_HLTH_TLS_CA_BUNDLE`) | empty | the estate's CA certificates (one PEM file, absolute path), trusted by every certificate check, provider tls check and provider login call beside the system's store and the entry's `ca_file` |
| `hlth.plugin.enabled` (`AO_HLTH_PLUGIN_ENABLED`) | `false` | plugin checks run at all; off, a configured plugin is a warn check and nothing is started |
| `hlth.plugin.dirs` (`AO_HLTH_PLUGIN_DIRS`) | `/usr/local/libexec/ao-hlth-plugins /usr/lib64/nagios/plugins /usr/lib/nagios/plugins` | the directories a plugin program must lie in (absolute, resolved: no link out) |
| `hlth.otlp.endpoint` (`AO_HLTH_OTLP_ENDPOINT`) | empty | the OTLP/HTTP metrics URL the agent pushes the check states to after every cheap pass (`https://host:4318/v1/metrics`; `http` to a loopback address only); empty = no push ([OTLP push](checks.md#otlp-push)) |
| `hlth.otlp.token` (`AO_HLTH_OTLP_TOKEN`) | empty | the push's bearer token as a secret reference (`env:`, `file:`, `vault:`, `credential:`, `safe://`), resolved for each push; a value is refused; empty = no token |

- The ignore list and the allow-list differ: an accepted unit stays visible with its reason, owner and review date; an ignored one is dropped. The shipped allow-list already accepts `pmlogger_farm.service` and `yggdrasil.service`.

## allow.yaml — known and accepted

- One list per estate: `accepted: [{component, check, reason, owner, review, node}]`; `check` is a glob, `node` optional.
- A covered check is shown with its reason and not counted; an entry past its review date covers nothing and is a finding (`hlth:allow:<component>/<check>`, warn).
- Without the file the shipped list applies: [`specs/configs/allow.yaml`](../../specs/configs/allow.yaml) (`pmlogger_farm`, `yggdrasil` on the nodes).

## Notifications

- Every published change is an event through ntfr, one set per scope: `hlth.ao.check.fail`, `hlth.ao.check.warn`, `hlth.ao.check.pass` (resolving) for AO health, `hlth.provider.check.fail|warn|pass` for provider health ([`checks.md`](checks.md#alerts)).
- ntfr's shipped route `hlth-alertmanager` sends both to every `alertmanager` channel of the central file.
- ntfr's shipped route `hlth-admission` sends `hlth.admission.fail|warn|pass` (the node takes no new work, or is near it) to every channel of the central file; by mail only the critical one and its end, at most one mail per cause and hour.
- Two routes in `$AO_HOME/config/hlth/notify.toml` send each scope its own way — AO health to the platform's on-call, provider health to the estate's operations (ServiceNow through icsf):

```toml
[[route]]
name = "hlth-alertmanager"
off = true

[[route]]
name = "platform-oncall"
events = ["hlth.ao.*"]
channel_kinds = ["alertmanager"]

[[route]]
name = "estate-operations"
events = ["hlth.provider.*"]
channel_kinds = ["icsf"]
```

- `$AO_HOME/config/hlth/notify.toml` holds hlth's own routes (ntfr's family layer); `AO_HLTH_NOTIFY=off` switches the events off.

<!-- GENERATED by ao-ao/scripts/build/gen-firewall-docs.py — do not edit; source: specs/deploy/host/ports.yaml -->
## Firewall configuration

The ports the hlth family listens on, and what opens them.
The zone, the GUI and REST port blocks, the services `ao-gui` and `ao-api`, and opening or checking a port by hand are the same for every family: [the fleet's firewall](../../../ao/docs/md/firewall.md).

| port | proto | what | binds by default | opened by |
|---|---|---|---|---|
| 7884 | tcp | the GUI (its port P in `$AO_DATA/ao/guip-ports.map`) | 127.0.0.1 (`AO_GUIP_HOST`) | service `ao-gui` |
| 7899 | tcp | the node's health agent (ao-hlth.service, aoex hlth serve) — /health, /health/live, /health/ready, /health/merged, /health/model | 0.0.0.0 (the setting `listen` of `$AO_HOME/config/hlth/hlth.yaml`) | service `ao-gui` (its range ends at 7899); on an AO node `fleet/nodes/install/hlth-node.sh` adds a rich rule for the node network only |

- 7884 is the reference host's value of P.
- 7899 is the port the GUI never assigns: it is the health agent's.
<!-- END GENERATED firewall -->
