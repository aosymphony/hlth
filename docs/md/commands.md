---
kind: reference
topic: commands
---

# HLTH commands

*Every command of the health family, `aoex hlth` (binary `aoex-hlth`). Sources: the clap tree in `cli/src/main.rs`, the generated surface spec `specs/run/cli/cli.yaml`, the cards in `specs/run/wf/atomic/`. What is checked and how it rolls up: [`checks.md`](checks.md).*

## How the commands are classified

- Every command is **atomic**: one compiled command, one generated card in `specs/run/wf/atomic/` (8 cards).
- `status`, `check`, `explain`, `report` and `show hsm` are reads: they change nothing (a read's run is its own preview).
- `status`, `check` and `explain` take `--scope ao|provider|all` (default `all`): AO health — AO's own platform — and provider health — the providers registered with prvd — are two trees with a verdict each ([`checks.md`](checks.md#two-scopes-ao-health-and-provider-health)).
- `serve` is the agent, a standing service — no run to preview; `serve --once` runs every probe class once.
- Exit of `status` and `check`: 0 pass, 1 warn, 2 fail, 3 no answer or a configuration that does not hold.

## status

```sh
aoex hlth status [--scope all|ao|provider] [--url URL] [--node] [--json]
```

- Reads the agent (default `http://127.0.0.1:7899`): `/health/merged` — this node's checks and every peer's last answer.
- `--scope ao`: AO health, rolled up through the model of this installation: estate → offer → service → node → check, each level with its status and the check that decided it; the accepted failures with their reasons.
- `--scope provider`: provider health: providers → class → subclass → provider → check, each provider with its endpoint; a provider not pass shows its checks; the sources (prvd's registry, moni's grid) beside the classes.
- `--scope all` (default): both trees under the titles `AO health` and `Provider health`; the exit is the worse verdict.
- `--node`: this node's own `/health`, node → component → check.
- `--json`: the answer of `/health/model?scope=` — `rollup` (AO), `provider` (the provider tree), `providers` (the registry), `scopes` (each scope's verdict), the checks of the scope (with `--node`: the health+json answer).
- No agent answers: the state it left (`$AO_DATA/hlth/state.json`, HLTH1008W); none left: HLTH1009E, exit 3.

## check

```sh
aoex hlth check [--scope all|ao|provider] [--class all|cheap|request|hourly] [--component C] [--config PATH] [--json]
```

- `--scope provider`: only the providers' checks (component `provider`, the sources `providers`); they run in the class `request`.
- Runs the probes now, here, once: no hold, no events, nothing written; the allow-list applied.
- `--class` picks the probes by cost; `--component` narrows to one component (none of that name: HLTH1004E, exit 3).
- A configuration, a threshold or an allow-list that does not hold: HLTH1001E, HLTH1002E, HLTH1003E, exit 3.

## explain

```sh
aoex hlth explain [--scope all|ao|provider] [--check NAME] [--url URL] [--json]
```

- `--scope provider`: from the provider verdict through the class, the subclass and the provider to the check, its probe, value, output and the provider's source (its connection file); `--check` names a provider (`servicenow/prod`), its check (`servicenow/prod/provider:login`), a prvd provider (`servicenow`) or a class (`itsm`).
- `--scope all` (default): without `--check` the AO estate's reason when AO is not pass, else the providers'; a `--check` is looked up in AO's checks first, then the providers'.
- Walks a fail down: the estate, the offer, the service with its rule and members, the node, the component, the check — then the probe (kind and target), the value, the output, the probe's raw answer, the time, the hold and the allow-list.
- Default: the check that decided the estate's status. `--check` names a check (`ao02/ceph:quorum`, `ceph:quorum`), a component (`ceph`) or a node (`ao02`); every non-pass check it matches is explained.
- A name nothing matches: HLTH1005E, exit 3.

## report

```sh
aoex hlth report [--scope all|ao|provider] [--window 30d] [--url URL] [--json]
```

- Reporting per scope over the period back from now (`90m`, `24h`, `7d`, `2w`; a bare number = seconds), from the transition ledger ([`checks.md`](checks.md#reporting-the-ledger)).
- Per scope: the availability (the share of the period without a fail), the failures (changes to fail), the MTTR (fail → recovery, over the recovered failures), the downtime; the same per AO service (`--scope ao`) or provider class (`--scope provider`); then the failures, newest first.
- Reads the agent's `/health/report?scope=&period=`; no agent answers: the ledger here (`$AO_DATA/hlth/ledger.jsonl`, HLTH1011W).
- `--json`: `{from, to, scope, ao: {...}, provider: {...}}`, each `{total, groups, failures}`.
- A period that does not read: HLTH1010E, exit 3.

## show hsm

```sh
aoex hlth show hsm [--pkcs11-module nitrokey|yubihsm|softhsm|PATH] [--token-label LABEL] [--key-label LABEL]… [--output text|json]
```

- Loads the PKCS#11 module (default `nitrokey` = OpenSC's `/usr/lib64/pkcs11/opensc-pkcs11.so`) and shows every slot and the token in it: label, manufacturer, model, serial, firmware, the user and SO PIN retry state from the token flags (`ok`, `count-low`, `final-try`, `locked`), the mechanisms, the public objects (class, label, key type, bits, id).
- A read-only session, never logged in: no PIN is asked, no try is spent.
- The findings: the module answers, the token `--token-label` is there (empty: any), every `--key-label` object is on it, the user PIN neither low (warn) nor on its final try or locked (fail); the rules are fndn-pkcs11's ([`checks.md`](checks.md), node (HSM)).
- `--output json`: `{facts, expect, findings, status}` — what the node kit's helper `ao-hsm-read` publishes for the agent's check `hsm` and what the hardware-visit check (op/ao `fleet/nodes/install/hw-visit-check.py`) reads.
- pcscd lets only root or a user of an active session at the card reader: over ssh, run it with sudo or read the published reading `/run/ao-read/ao-hsm-read.out`.
- Exit 0 ok, 1 warn, 2 fail.

## serve

```sh
aoex hlth serve [--listen ADDR] [--config PATH] [--once] [--json]
```

- The agent (unit `ao-hlth`): the probes by cost, the hold, the allow-list, the events, the peers, the state; answers GET `/health/live`, `/health/ready`, `/health`, `/health/merged`, `/health/model?scope=ao|provider|all`, `/health/report?scope=…&period=…` (`/healthz` = live) as `application/health+json`.
- Probes the providers when `providers.node` names this node or is empty; appends every published change to the ledger.
- `--listen`: default the configuration's `listen`, else `0.0.0.0:7899`; a port it cannot bind: HLTH1006E.
- `--once`: every class once, the answer printed, the state written, the events raised; exit by the status.

## set policy · get policy

- The fleet's parameter policies (ao-clap), as in every family: [`policies.md`](policies.md).
