#!/bin/sh
# Type-checks mirume-grid for Windows and Linux on a Mac without a C cross
# toolchain. Bundled SQLite's C build is stubbed out; `cargo check` never
# links, so the Rust code is still fully checked for each target.
set -e
here=$(cd "$(dirname "$0")" && pwd)
for t in x86_64-pc-windows-msvc x86_64-unknown-linux-gnu; do
  u=$(echo "$t" | tr - _)
  echo "== $t"
  env "CC_$u=/usr/bin/true" "AR_$u=$here/fake-ar.sh" \
    cargo check -p mirume-grid --all-targets --target "$t" "$@"
done
