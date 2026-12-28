#!/usr/bin/env bash
# list service-groups.sh — standalone shell form of ../../../specs/run/wf/atomic/list.service-groups.yaml.
# The services that run all the time, on one node or on several: what
# each is, where it runs, whether it is a cluster, how it stands
# 1 step(s).
# Optional (--flag, or environment variable): --workflow, --workload,
# --timeout, --config, --output, --time-limit, --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
TIMEOUT="${TIMEOUT:-3}"
CONFIG="${CONFIG:-}"
OUTPUT="${OUTPUT:-text}"
TIME_LIMIT="${TIME_LIMIT:-}"
MEMORY_LIMIT="${MEMORY_LIMIT:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --workflow) WORKFLOW="$2"; shift 2 ;;
    --workload) WORKLOAD="$2"; shift 2 ;;
    --timeout) TIMEOUT="$2"; shift 2 ;;
    --config) CONFIG="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --time-limit) TIME_LIMIT="$2"; shift 2 ;;
    --memory-limit) MEMORY_LIMIT="$2"; shift 2 ;;
    -h | --help) grep "^# " "$0" | sed "s/^# //"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

log() { printf '[%s] %s\n' "$(date -u +%FT%TZ)" "$*" >&2; }

log "Step 1/1: service-groups"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth list service-groups --timeout "${TIMEOUT}" --config "${CONFIG}" --output "${OUTPUT}"

log "list service-groups complete."
