#!/bin/sh
# Runs once per Flatpak install/update inside /app/extra after Flatpak has
# downloaded and verified mirume.tar.gz (extra-data).
set -eu
if command -v bsdtar >/dev/null 2>&1; then
  bsdtar -xf mirume.tar.gz --strip-components 1
else
  tar -xzf mirume.tar.gz --strip-components 1
fi
rm -f mirume.tar.gz
chmod 755 mirume mirume-raw-worker 2>/dev/null || true
