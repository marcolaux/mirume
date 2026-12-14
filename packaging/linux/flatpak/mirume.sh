#!/bin/sh
# Flatpak entry point (`command: mirume`).
set -eu
export TMPDIR="${XDG_RUNTIME_DIR}/app/${FLATPAK_ID}"
export MIRUME_RESOURCES_DIR="/app/extra/resources"
if [ -d "/app/extra/lib" ]; then
  export LD_LIBRARY_PATH="/app/extra/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
fi
exec /app/extra/mirume "$@"
