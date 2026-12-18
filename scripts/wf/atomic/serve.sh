#!/usr/bin/env bash
# serve.sh — standalone shell form of ../../../specs/run/wf/atomic/serve.yaml.
# The health agent: the probe loop and the health+json answers
# 1 step(s).
# Optional (--flag, or environment variable): --workflow, --workload,
# --listen, --config, --once, --output, --time-limit, --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
LISTEN="${LISTEN:-}"
CONFIG="${CONFIG:-}"
ONCE="${ONCE:-false}"
OUTPUT="${OUTPUT:-text}"
TIME_LIMIT="${TIME_LIMIT:-}"
MEMORY_LIMIT="${MEMORY_LIMIT:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --workflow) WORKFLOW="$2"; shift 2 ;;
    --workload) WORKLOAD="$2"; shift 2 ;;
    --listen) LISTEN="$2"; shift 2 ;;
    --config) CONFIG="$2"; shift 2 ;;
    --once) ONCE="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --time-limit) TIME_LIMIT="$2"; shift 2 ;;
    --memory-limit) MEMORY_LIMIT="$2"; shift 2 ;;
    -h | --help) grep "^# " "$0" | sed "s/^# //"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

log() { printf '[%s] %s\n' "$(date -u +%FT%TZ)" "$*" >&2; }

log "Step 1/1: serve"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth serve --listen "${LISTEN}" --config "${CONFIG}" --once "${ONCE}" --output "${OUTPUT}"

log "serve complete."
