#!/bin/sh
# Stub archiver for check-only cross builds (see check-cross.sh): creates the
# archive it was asked for, empty. `cargo check` never links, so that is enough.
for a in "$@"; do
  case "$a" in
    -out:*|/OUT:*|-OUT:*) touch "${a#*:}";;
    *.lib|*.a) touch "$a";;
  esac
done
exit 0
