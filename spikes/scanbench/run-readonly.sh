#!/bin/sh
# Runs scanbench-rs under a macOS sandbox profile in which the kernel refuses
# every file write, whatever the program tries. Usage: ./run-readonly.sh <folder> [options]
set -eu
here=$(cd "$(dirname "$0")" && pwd)
bin="$here/../../build/spike-target/release/scanbench-rs"
[ -x "$bin" ] || { echo "build first: cargo build --release (in $here)"; exit 1; }
exec sandbox-exec -p '(version 1)(allow default)(deny file-write*)' "$bin" "$@"
