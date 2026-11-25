#!/usr/bin/env bash
# A stand-in notifier: every call's arguments, one per line, appended to
# $HLTH_NOTIFY_LOG with a blank line after; answers like `aoex ntfr send --json`.
for a in "$@"; do printf '%s\n' "$a"; done >> "$HLTH_NOTIFY_LOG"
echo >> "$HLTH_NOTIFY_LOG"
echo '{"delivered":[{"channel":"am","kind":"alertmanager","ok":true,"detail":"http 200"}],"ok":true}'
