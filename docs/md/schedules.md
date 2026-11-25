---
kind: reference
topic: schedules
---

# HLTH schedules

*The health family ships no schedule of the workflow engine: the agent (unit ao-hlth) is its own clock. Schedules are the workflow engine's ([`wfen/docs/md/schedules.md`](../../../wfen/docs/md/schedules.md)).*

## Time in the health family

- The probes run by cost: cheap every 60 s, requests and journeys every 5 min, certificates, backups and tokens every hour (settings `hlth.interval.*`).
- A status is published after it held: 2 runs to get worse, 3 to recover (settings `hlth.hold.*`).
- Another node's agent silent for 3 cheap intervals is a fail (setting `hlth.peer.silent-intervals`).
