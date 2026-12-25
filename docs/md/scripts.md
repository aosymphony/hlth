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
