---
kind: reference
topic: results
---

# HLTH results

*The health family keeps the state now, not a history: the history is obsv's. It has no `specs/run/results.yaml`, and its cards carry no `results:`.*

## The state now

- `$AO_DATA/hlth/state.json` (0640): every check with its held status and since when, the hold counters, the secrets present at the last pass, the peers' last answers. Written after every pass, whole (tmp + rename).
- A node cut off still knows its own state; `aoex hlth status` reads it when no agent answers (HLTH1008W).

## Outputs

| Command | Result | Where |
|---|---|---|
| `status` | the estate → offer → service → node → check tree, or this node's health+json | stdout; exit 0 pass, 1 warn, 2 fail, 3 no answer |
| `check` | the probes' results now (no hold, nothing written) | stdout (text or health+json) |
| `explain` | the walk from the estate down to a probe | stdout (text or JSON) |
| `serve` | the agent's answers | HTTP (application/health+json), `$AO_DATA/hlth/state.json`, events through ntfr |
