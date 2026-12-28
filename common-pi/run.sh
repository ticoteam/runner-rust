#!/usr/bin/env bash
set -euo pipefail
test "$RUNNER_ENVIRONMENT" = github-hosted
test "$RUNNER_OS-$RUNNER_ARCH" = Linux-X64
cd "$(dirname "$0")/.."
index=0
failed=0
for size in 1 10 30; do
  for label in "$@"; do
    case "$label" in
      rust|blood|rattle) ;;
      *) exit 2 ;;
    esac
    index=$((index+1))
    echo "Begin $size $label"
    timeout 215 python3 common-pi/trial.py "$label" "$size" "$index" "$RUNNER_TEMP/pipe-$label" "$label" || failed=1
  done
done
exit "$failed"
