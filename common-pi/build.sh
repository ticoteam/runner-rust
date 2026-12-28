#!/usr/bin/env bash
set -euo pipefail
test "${RUNNER_ENVIRONMENT}" = github-hosted
test "$RUNNER_OS-$RUNNER_ARCH" = Linux-X64
cd "$(dirname "$0")/.."
root=$PWD
test "$(git -C rust rev-parse HEAD)" = c10612f597df11025cf7ea3414bdce96b41347b7
test "$(git -C blood rev-parse HEAD)" = 4c2e391835399b202e399f77e825210274062d54
if [[ $1 = rust ]]; then
  # The Rust launcher embeds its single synthetic Pi peer at compile time.
  cp common-pi/pi.py rust/tests/fixtures/pi_rpc.py
  cd rust
  cargo build --release --locked --bin tico-runner
  cp target/release/tico-runner "$RUNNER_TEMP/pipe-rust"
elif [[ $1 = blood ]]; then
  cd blood
  bash ci/bootstrap.sh
  compiler=$(find "$RUNNER_TEMP/compiler" -type f -name blood -perm -100 -print -quit)
  "$compiler" build --release runner.main -o "$RUNNER_TEMP/pipe-blood"
else
  exit 2
fi
