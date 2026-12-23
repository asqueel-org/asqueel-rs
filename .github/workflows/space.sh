#!/usr/bin/env bash
# Sample used space across the job on hosted Linux and macOS runners.
set -eu
file="$RUNNER_TEMP/space-kib"
if [[ $1 == start ]]; then
  (while true; do df -k . | tail -1 | awk '{print $3}' >> "$file"; sleep 3; done) </dev/null >/dev/null 2>&1 &
elif [[ -s $file ]]; then
  awk 'NR==1 {b=$1} $1>p {p=$1} END{print "Peak used KiB",p,"increase",p-b,"samples",NR}' "$file"
fi
