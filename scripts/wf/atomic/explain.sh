#!/usr/bin/env bash
# explain.sh — standalone shell form of ../../../specs/run/wf/atomic/explain.yaml.
# Walk a fail down to the probe and its output, per scope
# 1 step(s).
# Optional (--flag, or environment variable): --workflow, --workload,
# --scope, --check, --url, --output, --time-limit, --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
SCOPE="${SCOPE:-all}"
CHECK="${CHECK:-}"
URL="${URL:-http://127.0.0.1:7899}"
OUTPUT="${OUTPUT:-text}"
TIME_LIMIT="${TIME_LIMIT:-}"
MEMORY_LIMIT="${MEMORY_LIMIT:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --workflow) WORKFLOW="$2"; shift 2 ;;
    --workload) WORKLOAD="$2"; shift 2 ;;
    --scope) SCOPE="$2"; shift 2 ;;
    --check) CHECK="$2"; shift 2 ;;
    --url) URL="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --time-limit) TIME_LIMIT="$2"; shift 2 ;;
    --memory-limit) MEMORY_LIMIT="$2"; shift 2 ;;
    -h | --help) grep "^# " "$0" | sed "s/^# //"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

log() { printf '[%s] %s\n' "$(date -u +%FT%TZ)" "$*" >&2; }

log "Step 1/1: explain"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth explain --scope "${SCOPE}" --check "${CHECK}" --url "${URL}" --output "${OUTPUT}"

log "explain complete."
