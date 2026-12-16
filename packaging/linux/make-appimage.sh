#!/usr/bin/env bash
# Run from the repository root with the release binary in target/release.
set -euo pipefail

# cargo-packager 0.11.8 gives its downloaded AppRun mode 0764. Copying that
# into AppDir under umask 022 leaves only the packager able to launch it.
# Stage the same upstream binary with the correct mode in a private cache.
arch=$(uname -m)
case "$arch" in
  x86_64) sha=f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f ;;
  aarch64) sha=072f17c0895a85c490282fe5395c5007e5fc75da727e553b3b8fb680feb11578 ;;
  *) echo "Unsupported AppImage architecture: $arch" >&2; exit 1 ;;
esac
cache=$(mktemp -d)
trap 'rm -rf "$cache"' EXIT
umask 022
curl -fsSL --retry 3 -o "$cache/AppRun" \
  "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-$arch"
printf '%s  %s\n' "$sha" "$cache/AppRun" | sha256sum --check
install -Dm755 "$cache/AppRun" "$cache/.cargo-packager/AppImage/AppRun-$arch"
XDG_CACHE_HOME="$cache" cargo packager --config packaging/Packager.toml --release --formats appimage
