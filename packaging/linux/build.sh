#!/usr/bin/env bash
# Builds dist/Trackcast-linux-x64.tar.gz, which install.sh downloads. Build it on the oldest
# distribution to support: the program needs at least the glibc it was built with. The
# message about old systems in install.sh names that version.
# With an icon, it also needs ImageMagick.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/../.."

cargo build --release --locked -p trackcast

STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT
cp target/release/trackcast packaging/linux/trackcast.desktop LICENSE "$STAGE"
if [[ -f assets/icon.png ]]; then
    convert assets/icon.png -resize 256x256 "$STAGE/trackcast.png"
fi
mkdir -p dist
tar -czf dist/Trackcast-linux-x64.tar.gz -C "$STAGE" .
