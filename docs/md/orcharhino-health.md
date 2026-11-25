---
kind: guide
topic: orcharhino-health
---

# orcharhino health

*Continuous, read-only health of orcharhino servers and their smart proxies (capsules), by AO's health family `hlth` and its monitoring in moni and obsv. The same checks serve Red Hat Satellite and Foreman with Katello: the three answer one API. The check catalogue: [`checks.md`](checks.md#orcharhino-satellite-foreman-with-katello).*

## What it gives

- One verdict per orcharhino: "orcharhino <name>" pass, warn or fail, with the check that decided it.
- Below it the server and each smart proxy, each with its own verdict; a proxy's problem carries its reason up to the server and to the orcharhino.
- `aoex hlth status --scope provider` shows the tree; `aoex hlth explain --scope provider` walks from the verdict down to the check, the request it made and the answer's words.
- Every change of a check is an event `hlth.provider.check.fail|warn|pass` to Alertmanager through ntfr (labels `provider`, `class`, `check`).
- The GUI's Health window shows the provider health section; Dashboards › Reporting the availability report per provider.
- moni's pack `orcharhino` keeps the readings over time (obsv's API collector, spec `cm/orcharhino`), with default thresholds.

## What is checked

- The server answers: Foreman's status, its database and cache.
- The Katello services: Candlepin (and its authentication and events), foreman-tasks, the Katello event daemon, the Katello agent where installed, Pulp 3 and Pulp's content app.
- Pulp: workers online, content apps online, its database and Redis connected, storage free.
- Candlepin: answers and runs in normal mode (not suspended).
- Tasks: paused tasks, tasks running longer than 6 hours, tasks ended in error in the last 24 hours, and among them repository sync, content view publish and promote and capsule sync.
- Subscription manifests: days until each organization's manifest subscriptions end.
- Certificates: the server's and each smart proxy's TLS certificate, days until it expires and whether its chain verifies against the given CA.
- Smart proxies: reachable, their features, and for each capsule its last content sync (failed, too old, never).
- Every threshold is a setting of the estate (`hlth.foreman.*`, `hlth.certificate.*`, `hlth.disk.*`).

## What it needs

- AO with the family `hlth` on one node that reaches the orcharhino server and its smart proxies over HTTPS (443 for the server; the proxies' URLs, usually 9090 or 443).
- A connection of type `katello` in `$AO_HOME/config/connections/katello/<name>.yaml`:

```yaml
url: https://orcharhino.example.com
flavour: orcharhino
user: ao-health
password_file: /etc/ao/secrets/orcharhino-ao-health.pw   # 0600; or password_env / password_ref (Vault)
ca_file: /etc/pki/katello/certs/katello-server-ca.crt    # the server's CA
organizations: [ACME]                                    # empty = every organization
```

- A read-only orcharhino user `ao-health` (local or LDAP), with a password or a personal access token, and a role with these view permissions only:
  - `view_smart_proxies` (Smart proxy)
  - `view_foreman_tasks` (ForemanTasks::Task)
  - `view_organizations` (Organization)
  - `view_subscriptions` (Katello::Subscription)
  - `view_capsule_content` (SmartProxy, Katello capsule content)
- The user is assigned to the organizations and locations to be checked.
- `/api/ping`, `/pulp/api/v3/status/` and `/rhsm/status` answer without any permission.
- The secret is only referenced: it is read into memory for the call, handed to curl on stdin, and never written into a check, a log, an event or a report.

## What it does not do

- It never changes anything: every request is a GET; it starts no sync, resumes or cancels no task, refreshes no proxy, imports no manifest.
- It does not log in to the servers or proxies by SSH and reads no files on them; disk and memory of the hosts are not checked (only Pulp's storage free, as Pulp reports it).
- It does not check the managed hosts (their errata, their configuration status): that is moni's host monitoring and iclc's patch management.
- It does not repair: the explanation names the check and the answer; the operator acts in orcharhino.
- It does not watch the Satellite/orcharhino services on the host (systemd units, PostgreSQL): those are the product's own `foreman-maintain health check`.

## The state of the proof

- The checks are built against the published contracts of Foreman 3.x, Katello 4.x, Pulp 3 and Candlepin; each field read names its source (`lib/src/providers/foreman.rs`, `SOURCES`).
- Recorded answers in the shape of Foreman 3.12 / Katello 4.14 (a healthy server with one capsule, and the same failing) test every check both ways, and a stand-in server tests the commands end to end (scenario `orcharhino-health`).
- No orcharhino is reachable from the test estate: no check is proven against orcharhino itself yet; ATIX's test set is to prove them.
