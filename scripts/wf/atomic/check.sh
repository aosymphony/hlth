#!/usr/bin/env bash
# check.sh — standalone shell form of ../../../specs/run/wf/atomic/check.yaml.
# Run the probes now, here, once — no hold, no events, nothing written
# 1 step(s).
# Optional (--flag, or environment variable): --workflow, --workload,
# --scope, --class, --component, --config, --output, --time-limit,
# --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
SCOPE="${SCOPE:-all}"
CLASS="${CLASS:-all}"
COMPONENT="${COMPONENT:-}"
CONFIG="${CONFIG:-}"
OUTPUT="${OUTPUT:-text}"
TIME_LIMIT="${TIME_LIMIT:-}"
MEMORY_LIMIT="${MEMORY_LIMIT:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --workflow) WORKFLOW="$2"; shift 2 ;;
    --workload) WORKLOAD="$2"; shift 2 ;;
    --scope) SCOPE="$2"; shift 2 ;;
    --class) CLASS="$2"; shift 2 ;;
    --component) COMPONENT="$2"; shift 2 ;;
    --config) CONFIG="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --time-limit) TIME_LIMIT="$2"; shift 2 ;;
    --memory-limit) MEMORY_LIMIT="$2"; shift 2 ;;
    -h | --help) grep "^# " "$0" | sed "s/^# //"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

log() { printf '[%s] %s\n' "$(date -u +%FT%TZ)" "$*" >&2; }

log "Step 1/1: check"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth check --scope "${SCOPE}" --class "${CLASS}" --component "${COMPONENT}" --config "${CONFIG}" --output "${OUTPUT}"

log "check complete."
