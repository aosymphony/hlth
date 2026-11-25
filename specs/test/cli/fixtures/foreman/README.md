# Foreman 3.x / Katello 4.x answers — the orcharhino health adapter's fixtures

Written against the published contracts (`lib/src/providers/foreman.rs` SOURCES names the source of every field): Foreman 3.12, Katello 4.14, pulpcore 3.49, Candlepin 4.4.
`positive/` is a healthy server with one capsule; `negative/` the same estate failing: Foreman's database inactive, pulp3 and candlepin_auth FAIL, no Pulp worker or content app, Pulp storage 4 % free, Candlepin in SUSPEND, six paused tasks, a publish running 11 h, five sync errors in 24 h, the manifest ending in 4 days, capsule1's last sync failed.
One file per request key (`key_of`: `/api/status` → `api-status.json`).
`now` of every expectation: 2026-11-25T12:00:00Z.
