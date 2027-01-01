---
kind: reference
title: HLTH — examples of every command
---

# HLTH: examples of every command

11 commands, 34 examples. Find the task in the list, copy the call, change the names.

Names, paths and addresses are examples (`example.com`, `192.0.2.x`, `/srv/demo`). A secret is always a reference (`safe://…`, `file:…`, `env:…`), never a value.

What stands behind an example:

- **tested in** a scenario: the test suite runs a call with these parameters; names and paths are replaced here. *Needs the real system* means the scenario runs only where that system is present.
- **checked against the command's parameters**: every name and value is accepted, but nobody ran this call in a test.

Every parameter of a command: `aoex hlth <command> --help`. The tests: [`tests.md`](tests.md).

## Find a task

**Look** (see, changing nothing)

| You want to | Command |
|---|---|
| Several estates in one view | [`list estates`](#hlth-list-estates) |
| The node's PKCS#11 tokens | [`show hsm`](#hlth-show-hsm) |
| The services that run all the time, on one node or on several | [`list service-groups`](#hlth-list-service-groups) |
| The health per scope | [`status`](#hlth-status) |
| Reporting per scope | [`report`](#hlth-report) |
| Walk a fail down to the probe and its output, per scope | [`explain`](#hlth-explain) |

**Check** (judge whether it is right)

| You want to | Command |
|---|---|
| Run the probes now, here, once | [`check`](#hlth-check) |

**Run** (start or steer work)

| You want to | Command |
|---|---|
| Start a service again that was stopped by hand, on one node or on every one | [`start service`](#hlth-start-service) |
| Stop a service on one node, or on every one | [`stop service`](#hlth-stop-service) |
| Restart a service on one node, or node by node on every one | [`restart service`](#hlth-restart-service) |
| The health agent | [`serve`](#hlth-serve) |

## Look

### hlth list estates

**Several estates in one view**

```sh
aoex hlth list estates
```

Result: Exit 0 every estate is operational; 1 one is degraded or not known; 2 one has an outage; 3 hlth.yaml names no estate or cannot be read. Checked against the command's parameters.

**The answer as JSON, for a script**

```sh
aoex hlth list estates --output json
```

Shows: `--output json`. Checked against the command's parameters.

### hlth show hsm

**The node's PKCS#11 tokens**

```sh
aoex hlth show hsm
```

Result: Exit 0 ok, 1 warn, 2 fail. Checked against the command's parameters.

**The answer as JSON, for a script**

```sh
aoex hlth show hsm --output json
```

Shows: `--output json`. Checked against the command's parameters.

### hlth list service-groups

**The services that run all the time, on one node or on several**

```sh
aoex hlth list service-groups --timeout 3
```

Shows: `--timeout`. Result: The text `n3 is not known`. Tested in [`service-groups`](../../specs/test/cli/wf/service-groups.yaml).

**The answer as JSON, for a script**

```sh
aoex hlth list service-groups --timeout 3 --output json
```

Shows: `--output json`. Tested in [`service-groups`](../../specs/test/cli/wf/service-groups.yaml).

### hlth status

**The health per scope**

```sh
aoex hlth status
```

Result: Exit 0 pass, 1 warn, 2 fail, 3 no answer and no state. Checked against the command's parameters.

**The providers registered with prvd; the answer as JSON, for a script**

```sh
aoex hlth status --scope provider --output json --url http://192.0.2.10:9
```

Shows: `--scope provider`, `--output json`, `--url`. Tested in [`orcharhino-health`](../../specs/test/cli/wf/orcharhino-health.yaml).

**For one node**

```sh
aoex hlth status --url https://server01.example.com --node true --output json
```

Shows: `--node true`. Tested in [`serve-agent`](../../specs/test/cli/wf/serve-agent.yaml).

### hlth report

**Reporting per scope**

```sh
aoex hlth report
```

Result: Exit 0; 3 the period does not read. Checked against the command's parameters.

**For scope `ao`; The window back from now**

```sh
aoex hlth report --scope ao --window 1d --url http://192.0.2.10:9
```

Shows: `--scope ao`, `--window`, `--url`. Tested in [`report-scopes`](../../specs/test/cli/wf/report-scopes.yaml).

**For scope `provider`**

```sh
aoex hlth report --scope provider --window 7d
```

Shows: `--scope provider`. Checked against the command's parameters.

**The answer as JSON, for a script**

```sh
aoex hlth report --output json --url http://192.0.2.10:9
```

Shows: `--output json`. Tested in [`report-scopes`](../../specs/test/cli/wf/report-scopes.yaml).

### hlth explain

**Walk a fail down to the probe and its output, per scope**

```sh
aoex hlth explain --url http://192.0.2.10:9
```

Shows: `--url`. Result: Exit 0, 3 when nothing matches or nothing answers. Tested in [`explain-fail`](../../specs/test/cli/wf/explain-fail.yaml).

**For scope `ao`; The check, component or node to explain**

```sh
aoex hlth explain --scope ao --check svc --url http://192.0.2.10:9
```

Shows: `--scope ao`, `--check`. Checked against the command's parameters.

**For scope `provider`**

```sh
aoex hlth explain --scope provider --url http://192.0.2.10:9
```

Shows: `--scope provider`. Tested in [`orcharhino-health`](../../specs/test/cli/wf/orcharhino-health.yaml).

**The answer as JSON, for a script**

```sh
aoex hlth explain --url http://192.0.2.10:9 --check svc --output json
```

Shows: `--output json`. Tested in [`explain-fail`](../../specs/test/cli/wf/explain-fail.yaml).

## Check

### hlth check

**Run the probes now, here, once**

```sh
aoex hlth check
```

Result: Exit 0 pass, 1 warn, 2 fail, 3 the configuration does not hold. Checked against the command's parameters.

**For class `cheap`; the answer as JSON, for a script**

```sh
aoex hlth check --class cheap --output json
```

Shows: `--class cheap`, `--output json`. Tested in [`downtime`](../../specs/test/cli/wf/downtime.yaml).

**Only this component's checks**

```sh
aoex hlth check --class cheap --component node
```

Shows: `--component`. Checked against the command's parameters.

## Run

### hlth start service

**Start a service again that was stopped by hand, on one node or on every one**

```sh
aoex hlth start service --service wikijs
```

Result: Exit 0 it runs; 1 not on every node, or not in time; 2 refused. Tested in [`service-acts`](../../specs/test/cli/wf/service-acts.yaml).

**See what would happen, and change nothing**

```sh
aoex hlth start service --service wikijs --dry-run true
```

Shows: `--dry-run true`. Result: What it would do; nothing is changed. Checked against the command's parameters.

**The answer as JSON, for a script**

```sh
aoex hlth start service --service wikijs --output json
```

Shows: `--output json`. Checked against the command's parameters.

### hlth stop service

**Stop a service on one node, or on every one**

```sh
aoex hlth stop service --service wikijs
```

Result: Exit 0 stopped; 1 not on every node, or not in time; 2 refused. Tested in [`service-acts`](../../specs/test/cli/wf/service-acts.yaml).

**See what would happen, and change nothing**

```sh
aoex hlth stop service --service wikijs --dry-run true
```

Shows: `--dry-run true`. Result: What it would do; nothing is changed. Tested in [`service-acts`](../../specs/test/cli/wf/service-acts.yaml).

**Give the reason, for the record**

```sh
aoex hlth stop service --service wikijs --reason 'a new disk'
```

Shows: `--reason`. Tested in [`service-acts`](../../specs/test/cli/wf/service-acts.yaml).

**For runs `wait`**

```sh
aoex hlth stop service --service wikijs --runs wait
```

Shows: `--runs wait`. Checked against the command's parameters.

### hlth restart service

**Restart a service on one node, or node by node on every one**

```sh
aoex hlth restart service --service keycloak --reason 'new settings'
```

Shows: `--service`, `--reason`. Result: Exit 0 it runs again; 1 not on every node, or not in time; 2 refused. Tested in [`service-acts`](../../specs/test/cli/wf/service-acts.yaml).

**For one node; confirm service: with --node all**

```sh
aoex hlth restart service \
  --service keycloak \
  --node all \
  --reason 'planned maintenance' \
  --confirm-service keycloak
```

Shows: `--node`, `--confirm-service`. Tested in [`service-acts`](../../specs/test/cli/wf/service-acts.yaml).

**See what would happen, and change nothing**

```sh
aoex hlth restart service --service keycloak --dry-run true
```

Shows: `--dry-run true`. Result: What it would do; nothing is changed. Checked against the command's parameters.

**For runs `wait`**

```sh
aoex hlth restart service --service keycloak --runs wait
```

Shows: `--runs wait`. Checked against the command's parameters.

### hlth serve

**The health agent**

```sh
aoex hlth serve
```

Checked against the command's parameters.

**The address to listen on**

```sh
aoex hlth serve --listen 127.0.0.1:8080
```

Shows: `--listen`. Result: The text `HLTH1007I the health agent of n1 listens on 127.0.0.1:`. Tested in [`serve-agent`](../../specs/test/cli/wf/serve-agent.yaml).

**Every class once, then exit**

```sh
aoex hlth serve --once true
```

Shows: `--once true`. Checked against the command's parameters.

## Without an example

- `delete policy`, `get policy`, `set policy`: the same in every family
