#!/usr/bin/env bash
# Run from the repository root with the release binary in target/release.
set -euo pipefail

# The stock launcher changes directory to AppDir/usr. Relative saves then land
# inside a temporary extraction or fail on a read-only mount. Stage our own
# launcher with execute permission for every user before cargo-packager runs.
arch=$(uname -m)
case "$arch" in
  x86_64|aarch64) ;;
  *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1 ;;
esac
cache=$(mktemp -d)
trap 'rm -rf "$cache"' EXIT
umask 022
install -Dm755 packaging/linux/AppRun "$cache/.cargo-packager/AppImage/AppRun-$arch"
XDG_CACHE_HOME="$cache" cargo packager --config packaging/Packager.toml --release --formats appimage
