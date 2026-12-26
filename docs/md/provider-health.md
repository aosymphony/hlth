---
kind: design
topic: provider-health
---

# Provider health — design note

*Why health has two scopes and how provider health is built. The mechanics: [`checks.md`](checks.md#provider-health); the configuration: [`configs.md`](configs.md#providers--provider-health). The architecture: the Claude Doc "AO health check architecture".*

## The ruling

- Health checks the health of the AO family and of the providers, and reports them apart: AO health and provider health.

## The decisions

| Decision | Why |
|---|---|
| Two scopes in one model, each its own tree and verdict | the platform's on-call and the estate's operations act on different things; a broken ServiceNow instance must not turn AO's estate red, and AO's Ceph must not hide behind a provider |
| The scope is the check's component (`provider`, `providers`) | every existing check, answer, hold and peer exchange stays as it is; a check carries its scope wherever it travels |
| The providers are prvd's registry, not a list of hlth's own | a connection added to the estate is a provider in provider health without a second declaration; `providers.list` only declares what has no connection or overrides one |
| Class › subclass › provider from prvd's catalogue | the same grouping as the Providers window and the dashboards by provider class |
| Reach and login are probed by hlth; the provider's own health and its assets are read from moni's status grid | reaching and logging in is AO's own ability to work with the provider; the provider's health signals are obsv's API collectors' readings and the assets are moni's — provider health summarises them per provider and never re-runs moni's checks |
| obsv's API collector is not linked | a substrate (hlth) does not depend on a product (obsv); its readings reach hlth through moni's grid, where obsv writes them |
| A provider AO cannot reach or log in to fails | moni may watch the provider's assets through another path; AO's work with it still fails |
| One node probes the providers (`providers.node`) | a provider is asked once, not once per node; empty = every node, and the merged view counts a check once |
| Separate events per scope (`hlth.ao.*`, `hlth.provider.*`) | routes send each scope its own way without filtering on labels |
| A compact transition ledger, one line per published change | the reports (availability, failures, MTTR) need the history the state does not keep; the published (held) changes are what the alerts said, so the report and the alerts agree |
| Downtime counts fail only | warn is degraded but serving, by the contract |

## Not built

- The `describe` handshake of an external provider's own probe: prvd's `probe` checks a part's tools and connections, the handshake per contribution is not built; provider health uses the type's known read-only call instead.
- A login call for every connection type: types without one check that their secret references resolve.
