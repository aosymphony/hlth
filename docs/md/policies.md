---
kind: reference
topic: policies
---

# HLTH policies

*The stored, named parameters of the health family's commands. hlth's parameter policies are the fleet policy (ao-clap `policy-lib`), the same model, store and precedence as in [every family](../../../ao/docs/md/policies.md#parameter-policies-in-every-family). What is checked and which failures are accepted are not policies: they are `hlth.yaml` and `allow.yaml` ([`configs.md`](configs.md)).*

## Parameter policies

- The commands a policy may be set for: `status`, `check`, `explain`, `serve`.
- A policy of `status` may hold the agent to read: `aoex hlth set policy --command status --name ao02 --url http://ao02:7899`.
