# ao-hlth — the platform's health

**One answer, at any moment, to "is the platform healthy, and are the providers it works with, and if not, what exactly is broken": a health agent on every node probes the node and the services AO runs, checks the other nodes, probes the providers registered with prvd, rolls the checks up in two scopes — AO health and provider health — and raises each change as an alert.**

- Independent probes: port, unit, request, quorum, disk, certificate, secret present, backup age, token valid.
- Adapters translate native signals into one contract (`application/health+json`): the node, Ceph, DAOS, PostgreSQL / pg_auto_failover, Keycloak, Pomerium + HAProxy, Wiki.js, the AO GUI daemons and engines.
- Hold against flapping (2 runs to fail, 3 to recover), every node checks everyone (a silent agent is reported by the others), known and accepted failures with a reason, an owner and a review date.
- The roll-up model check → service → offer → estate, derived from the deployment declarations; the deciding check named at every level.
- Provider health: every provider registered with prvd (the estate's connections), by provider class › subclass › provider — reachable, TLS, credentials accepted, its own health signal and moni's state of its assets.
- Two scopes, each its own tree, verdict, events (`hlth.ao.*`, `hlth.provider.*`) and report (availability, failures, MTTR from the transition ledger).
- Alerts through ntfr's shipped route `hlth-alertmanager` to Alertmanager; a recovery resolves.
- What is checked and how: [docs/md/checks.md](docs/md/checks.md).

## What is here

| Crate | What it holds |
|---|---|
| `hlth-lib` | the status functions, the check and the health+json answer, the probes, the adapters, the hold, the allow-list, the roll-up model, provider health, the ledger and the reports, the login journey, the events, the agent (loop, peers, state, HTTP answers) |
| `aoex-hlth` | `aoex hlth status` (the trees per scope), `check` (the probes now), `explain` (a fail walked down to its probe), `report` (availability, failures, MTTR per scope), `serve` (the agent, unit `ao-hlth`) |

> **substrate · platform** · kind service · surfaces: CLI (`aoex hlth`), daemon (`ao-hlth.service`, port 7899)

## Usage

```sh
aoex hlth status
aoex hlth status --scope provider
aoex hlth explain --check ceph:quorum
aoex hlth report --scope provider --period 7d
aoex hlth check --class cheap --component node
aoex hlth serve --once
```

## Documentation

- [checks.md](docs/md/checks.md) — the contract, the probes, the adapters, the hold, the model, the journey, the alerts
- [commands.md](docs/md/commands.md) — every command
- [configs.md](docs/md/configs.md) — `hlth.yaml`, the thresholds, the allow-list
- [orcharhino-health.md](docs/md/orcharhino-health.md) — orcharhino, Satellite, Foreman with Katello: what is checked, what it needs, what it does not do
- [tests.md](docs/md/tests.md) — the tests
