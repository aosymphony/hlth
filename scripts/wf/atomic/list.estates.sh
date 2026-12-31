#!/usr/bin/env bash
# list estates.sh — standalone shell form of ../../../specs/run/wf/atomic/list.estates.yaml.
# Several estates in one view: each one's state and the offers that do
# not run, as its own status page says
# 1 step(s).
# Optional (--flag, or environment variable): --workflow, --workload,
# --timeout, --config, --output, --time-limit, --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
TIMEOUT="${TIMEOUT:-10}"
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

log "Step 1/1: estates"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth list estates --timeout "${TIMEOUT}" --config "${CONFIG}" --output "${OUTPUT}"

log "list estates complete."
