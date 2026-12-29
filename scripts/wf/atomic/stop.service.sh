#!/usr/bin/env bash
# stop service.sh — standalone shell form of ../../../specs/run/wf/atomic/stop.service.yaml.
# Stop a service on one node, or on every one. It stays stopped, also
# after an update and a reboot, until somebody starts it
# 1 step(s).
# Required (export as environment variables): SERVICE
# Optional (--flag, or environment variable): --workflow, --workload,
# --node, --reason, --confirm-service, --confirm-warning, --timeout,
# --dry-run, --config, --output, --runs, --time-limit, --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

: "${SERVICE:?required — set the SERVICE environment variable}"

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
NODE="${NODE:-}"
REASON="${REASON:-}"
CONFIRM_SERVICE="${CONFIRM_SERVICE:-}"
CONFIRM_WARNING="${CONFIRM_WARNING:-false}"
TIMEOUT="${TIMEOUT:-120}"
DRY_RUN="${DRY_RUN:-false}"
CONFIG="${CONFIG:-}"
OUTPUT="${OUTPUT:-text}"
RUNS="${RUNS:-keep}"
TIME_LIMIT="${TIME_LIMIT:-}"
MEMORY_LIMIT="${MEMORY_LIMIT:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --workflow) WORKFLOW="$2"; shift 2 ;;
    --workload) WORKLOAD="$2"; shift 2 ;;
    --node) NODE="$2"; shift 2 ;;
    --reason) REASON="$2"; shift 2 ;;
    --confirm-service) CONFIRM_SERVICE="$2"; shift 2 ;;
    --confirm-warning) CONFIRM_WARNING="$2"; shift 2 ;;
    --timeout) TIMEOUT="$2"; shift 2 ;;
    --dry-run) DRY_RUN="$2"; shift 2 ;;
    --config) CONFIG="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --runs) RUNS="$2"; shift 2 ;;
    --time-limit) TIME_LIMIT="$2"; shift 2 ;;
    --memory-limit) MEMORY_LIMIT="$2"; shift 2 ;;
    -h | --help) grep "^# " "$0" | sed "s/^# //"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

log() { printf '[%s] %s\n' "$(date -u +%FT%TZ)" "$*" >&2; }

log "Step 1/1: service"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth stop service --service "${SERVICE}" --node "${NODE}" --reason "${REASON}" --confirm-service "${CONFIRM_SERVICE}" --confirm-warning "${CONFIRM_WARNING}" --timeout "${TIMEOUT}" --dry-run "${DRY_RUN}" --config "${CONFIG}" --output "${OUTPUT}" --runs "${RUNS}"

log "stop service complete."
