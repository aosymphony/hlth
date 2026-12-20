#!/usr/bin/env bash
# A stand-in notifier: every call's arguments, one per line, appended to
# $HLTH_NOTIFY_LOG with a blank line after; answers like `aoex ntfr send --output json`.
# A dry run (the agent's hourly check hlth:alert-path) sends nothing and is not recorded.
case " $* " in *' --dry-run '*) echo '{"dry_run":true,"channels":["am"],"sent":false}'; exit 0 ;; esac
for a in "$@"; do printf '%s\n' "$a"; done >> "$HLTH_NOTIFY_LOG"
echo >> "$HLTH_NOTIFY_LOG"
echo '{"delivered":[{"channel":"am","kind":"alertmanager","ok":true,"detail":"http 200"}],"ok":true}'
