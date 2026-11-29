#!/usr/bin/env bash
# show hsm.sh — standalone shell form of ../../../specs/run/wf/atomic/show.hsm.yaml.
# The node's PKCS#11 tokens (HSMs, smart cards), read without a PIN,
# and the findings against an expectation
# 1 step(s).
# Optional (--flag, or environment variable): --workflow, --workload,
# --pkcs11-module, --token-label, --key-label, --output, --time-limit,
# --memory-limit
# Generated from the wfen workflow by ao/gen-wf-scripts.py — edit the yaml.

set -euo pipefail

WORKFLOW="${WORKFLOW:-wfen}"
WORKLOAD="${WORKLOAD:-wlen}"
PKCS11_MODULE="${PKCS11_MODULE:-nitrokey}"
TOKEN_LABEL="${TOKEN_LABEL:-}"
KEY_LABEL="${KEY_LABEL:-}"
OUTPUT="${OUTPUT:-text}"
TIME_LIMIT="${TIME_LIMIT:-}"
MEMORY_LIMIT="${MEMORY_LIMIT:-}"

while [ $# -gt 0 ]; do
  case "$1" in
    --workflow) WORKFLOW="$2"; shift 2 ;;
    --workload) WORKLOAD="$2"; shift 2 ;;
    --pkcs11-module) PKCS11_MODULE="$2"; shift 2 ;;
    --token-label) TOKEN_LABEL="$2"; shift 2 ;;
    --key-label) KEY_LABEL="$2"; shift 2 ;;
    --output) OUTPUT="$2"; shift 2 ;;
    --time-limit) TIME_LIMIT="$2"; shift 2 ;;
    --memory-limit) MEMORY_LIMIT="$2"; shift 2 ;;
    -h | --help) grep "^# " "$0" | sed "s/^# //"; exit 0 ;;
    *) echo "unknown flag: $1" >&2; exit 2 ;;
  esac
done

log() { printf '[%s] %s\n' "$(date -u +%FT%TZ)" "$*" >&2; }

log "Step 1/1: hsm"
${TIME_LIMIT:+timeout ${TIME_LIMIT}} aoex hlth show hsm --pkcs11-module "${PKCS11_MODULE}" --token-label "${TOKEN_LABEL}" --key-label "${KEY_LABEL}" --output "${OUTPUT}"

log "show hsm complete."
