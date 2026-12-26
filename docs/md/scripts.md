---
kind: reference
topic: scripts
---

# HLTH scripts

*The shell entry point of the health family and the shell forms of its cards. The commands themselves are in [`commands.md`](commands.md).*

## The entry point

- `scripts/aoex.sh` delegates every command to the fleet driver: [the entry point](../../../ao/docs/md/scripts.md#the-entry-point).

```sh
aoex sdlc run test --family hlth          # the shell scenario suite
scripts/aoex.sh hlth install host units  # the agent's unit (ao-hlth.service)
```

## The recorded run on real hardware

- `scripts/live-hw-record.sh [--out DIR] [--aoex PATH]` (PATH: the aoex to ask, default the one on PATH) — on an AO node, read-only: records the raw readings (md arrays, EDAC, InfiniBand ports, drives, GPUs, the helpers' published readings in `/run/ao-read`) and `aoex hlth check --component node` (classes cheap and request) into DIR (default `$AO_DATA/hlth/live-hw/<node>-<time>`), then judges per hardware family — the hardware there and a check that read it — in `summary.md` and `summary.json`. Exit 0 every family the node has was read, 1 one was not (named), 2 the run could not be made. Scenario `live-hw` runs it only with `AO_HLTH_LIVE_HW=1`.

## The shell forms of the cards

- `scripts/wf/atomic/<command>.sh` — one standalone shell form per card of `specs/run/wf/atomic/` (6 of them): the compiled command as plain shell, for a host without the workflow engine.
- How the shell forms are made and run: [the shell forms of the cards](../../../ao/docs/md/scripts.md#the-shell-forms-of-the-cards-in-every-family).

| Script | Card |
|---|---|
| `check.sh` | `check` |
| `explain.sh` | `explain` |
| `get.policy.sh` | `get policy` |
| `serve.sh` | `serve` |
| `set.policy.sh` | `set policy` |
| `status.sh` | `status` |

## The node install step

- op/ao `fleet/nodes/install/hlth-node.sh` — the agent on a node: the configuration, the thresholds, the unit; a dry run by default (`--apply` does it).
