---
kind: reference
topic: commands
---

# HLTH commands

*Every command of the health family, `aoex hlth` (binary `aoex-hlth`). Sources: the clap tree in `cli/src/main.rs`, the generated surface spec `specs/run/cli/cli.yaml`, the cards in `specs/run/wf/atomic/`. What is checked and how it rolls up: [`checks.md`](checks.md).*

## How the commands are classified

- Every command is **atomic**: one compiled command, one generated card in `specs/run/wf/atomic/` (6 cards).
- `status`, `check` and `explain` are reads: they change nothing (a read's run is its own preview).
- `serve` is the agent, a standing service — no run to preview; `serve --once` runs every probe class once.
- Exit of `status` and `check`: 0 pass, 1 warn, 2 fail, 3 no answer or a configuration that does not hold.

## status

```sh
aoex hlth status [--url URL] [--node] [--json]
```

- Reads the agent (default `http://127.0.0.1:7899`): `/health/merged` — this node's checks and every peer's last answer — rolled up through the model of this installation: estate → offer → service → node → check, each level with its status and the check that decided it; the accepted failures with their reasons.
- `--node`: this node's own `/health`, node → component → check.
- `--json`: the roll-up and the checks (with `--node`: the health+json answer).
- No agent answers: the state it left (`$AO_DATA/hlth/state.json`, HLTH1008W); none left: HLTH1009E, exit 3.

## check

```sh
aoex hlth check [--class all|cheap|request|hourly] [--component C] [--config PATH] [--json]
```

- Runs the probes now, here, once: no hold, no events, nothing written; the allow-list applied.
- `--class` picks the probes by cost; `--component` narrows to one component (none of that name: HLTH1004E, exit 3).
- A configuration, a threshold or an allow-list that does not hold: HLTH1001E, HLTH1002E, HLTH1003E, exit 3.

## explain

```sh
aoex hlth explain [--check NAME] [--url URL] [--json]
```

- Walks a fail down: the estate, the offer, the service with its rule and members, the node, the component, the check — then the probe (kind and target), the value, the output, the probe's raw answer, the time, the hold and the allow-list.
- Default: the check that decided the estate's status. `--check` names a check (`ao02/ceph:quorum`, `ceph:quorum`), a component (`ceph`) or a node (`ao02`); every non-pass check it matches is explained.
- A name nothing matches: HLTH1005E, exit 3.

## serve

```sh
aoex hlth serve [--listen ADDR] [--config PATH] [--once] [--json]
```

- The agent (unit `ao-hlth`): the probes by cost, the hold, the allow-list, the events, the peers, the state; answers GET `/health/live`, `/health/ready`, `/health`, `/health/merged`, `/health/model` (`/healthz` = live) as `application/health+json`.
- `--listen`: default the configuration's `listen`, else `0.0.0.0:7899`; a port it cannot bind: HLTH1006E.
- `--once`: every class once, the answer printed, the state written, the events raised; exit by the status.

## set policy · get policy

- The fleet's parameter policies (ao-clap), as in every family: [`policies.md`](policies.md).
