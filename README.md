# ao-hlth — the platform's health

**One answer, at any moment, to "is the platform healthy, and if not, what exactly is broken": a health agent on every node probes the node and the services AO runs, checks the other nodes, rolls the checks up to the estate and raises each change as an alert.**

- Independent probes: port, unit, request, quorum, disk, certificate, secret present, backup age, token valid.
- Adapters translate native signals into one contract (`application/health+json`): the node, Ceph, DAOS, PostgreSQL / pg_auto_failover, Keycloak, Pomerium + HAProxy, Wiki.js, the AO GUI daemons and engines.
- Hold against flapping (2 runs to fail, 3 to recover), every node checks everyone (a silent agent is reported by the others), known and accepted failures with a reason, an owner and a review date.
- The roll-up model check → service → offer → estate, derived from the deployment declarations; the deciding check named at every level.
- Alerts through ntfr's shipped route `hlth-alertmanager` to Alertmanager; a recovery resolves.
- What is checked and how: [docs/md/checks.md](docs/md/checks.md).

## What is here

| Crate | What it holds |
|---|---|
| `hlth-lib` | the status functions, the check and the health+json answer, the probes, the adapters, the hold, the allow-list, the roll-up model, the login journey, the events, the agent (loop, peers, state, HTTP answers) |
| `aoex-hlth` | `aoex hlth status` (the estate tree), `check` (the probes now), `explain` (a fail walked down to its probe), `serve` (the agent, unit `ao-hlth`) |

> **substrate · platform** · kind service · surfaces: CLI (`aoex hlth`), daemon (`ao-hlth.service`, port 7899)

## Usage

```sh
aoex hlth status
aoex hlth explain --check ceph:quorum
aoex hlth check --class cheap --component node
aoex hlth serve --once
```

## Documentation

- [checks.md](docs/md/checks.md) — the contract, the probes, the adapters, the hold, the model, the journey, the alerts
- [commands.md](docs/md/commands.md) — every command
- [configs.md](docs/md/configs.md) — `hlth.yaml`, the thresholds, the allow-list
- [tests.md](docs/md/tests.md) — the tests
