#!/usr/bin/env bash
# Build Snapoleon.app from source on a Mac, sign it, and optionally run or install it.
#
#   packaging/macos/bundle.sh                      # release build, bundle in target/macos/Snapoleon.app
#   packaging/macos/bundle.sh --debug              # debug build (faster to compile)
#   packaging/macos/bundle.sh --run                # also open the built bundle where it is
#   packaging/macos/bundle.sh --install            # replace /Applications/Snapoleon.app when the GUI is closed
#   packaging/macos/bundle.sh --reset-permissions  # also make macOS forget every privacy grant of app.snapoleon
#
# Add --restart-running to --install or --run only after saving and closing your work.
# IPC quit discards unsaved edits. An install restarts a running GUI in the background unless --run is given.
#
# Signing decides whether macOS remembers the privacy permissions (Screen Recording, Accessibility) across
# rebuilds. TCC keys a grant to the app's designated requirement:
#   - a real certificate (Developer ID, or the local one from make-signing-identity.sh) gives
#     `identifier "app.snapoleon" and certificate leaf = ...`, which stays the same for every build;
#   - ad-hoc signing gives a requirement on the code hash, so every rebuild is a new app to TCC and the
#     switch in System Settings stops working until it is removed and granted again.
# The identity is $SNAPOLEON_SIGN_IDENTITY, else "Snapoleon Local Signing" when it exists, else ad-hoc.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
profile=release
install=0
run=0
restart_running=0
reset=0
for arg in "$@"; do
  case "$arg" in
    --debug) profile=debug ;;
    --install) install=1 ;;
    --run) run=1 ;;
    --restart-running) restart_running=1 ;;
    --reset-permissions) reset=1 ;;
    -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
    *) echo "unknown argument: $arg" >&2; exit 2 ;;
  esac
done
if [[ "$restart_running" == 1 && "$install" == 0 && "$run" == 0 ]]; then
  echo "--restart-running requires --install or --run." >&2
  exit 2
fi

lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
installed=/Applications/Snapoleon.app

# The same floor as LSMinimumSystemVersion in Info.plist and the release build.
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"

# Resolve a local override before changing directories. Leave an explicit
# empty setting intact so developers can build the embedded reader alone.
if [[ -n "${SNAPOLEON_SOKOL_PACKS:-}" ]]; then
  SNAPOLEON_SOKOL_PACKS="$(cd "$SNAPOLEON_SOKOL_PACKS" && pwd -P)"
  export SNAPOLEON_SOKOL_PACKS
fi
cd "$root"
target="${CARGO_TARGET_DIR:-"$root/target"}"
mkdir -p "$target/macos"
target="$(cd "$target" && pwd -P)"
built="$target/macos/Snapoleon.app"

# Headless MCP workers have no GUI socket. Match the executable inode, so
# another installed copy and unrelated processes named snapoleon never block us.
require_idle_bundle() {
  local exe="$1/Contents/MacOS/snapoleon" usage result=0
  [[ -e "$exe" ]] || return 0
  usage="$(/usr/sbin/lsof -nP -a -d txt -Fp -- "$exe" 2>&1)" || result=$?
  # With no selected processes lsof returns one and prints nothing.
  if [[ "$result" == 1 && -z "$usage" ]]; then return 0; fi
  if [[ "$result" == 0 ]]; then
    echo "Cannot replace $built while an app, CLI or MCP server is running from it." >&2
  else
    echo "Cannot verify whether $built is in use. Leaving it in place." >&2
  fi
  echo 'Build separately with CARGO_TARGET_DIR=target/side packaging/macos/bundle.sh' >&2
  return 1
}
if [[ "$install" == 0 && "$run" == 0 ]]; then require_idle_bundle "$built"; fi

bin_dir="$target${CARGO_BUILD_TARGET:+/$CARGO_BUILD_TARGET}/$profile"
if [[ "$profile" == release ]]; then
  cargo build --release --locked -p snapoleon --bin snapoleon
else
  cargo build --locked -p snapoleon --bin snapoleon
fi

version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
stage="$(mktemp -d "$target/macos/.bundle.XXXXXXXX")"
destination=""
cleanup() {
  local result=$?
  if [[ -e "$stage/previous.app" && ! -e "$built" ]]; then
    mv "$stage/previous.app" "$built" || return 1
  fi
  rm -rf "$stage"
  if [[ -n "$destination" ]]; then
    if [[ -e "$destination/previous.app" ]]; then
      if [[ ! -e "$installed" ]]; then
        mv "$destination/previous.app" "$installed" || return 1
      elif (( result != 0 )); then
        echo "Previous app retained at $destination/previous.app" >&2
        return
      fi
    fi
    rm -rf "$destination"
  fi
}
trap cleanup EXIT
app="$stage/Snapoleon.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin_dir/snapoleon" "$app/Contents/MacOS/snapoleon"
cp packaging/macos/snapoleon.icns "$app/Contents/Resources/snapoleon.icns"

triple="${CARGO_BUILD_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
bash packaging/macos/stage-sokol.sh "$app/Contents/Resources" "$triple"
# Doctor and the GUI must use the staged readers, even for an override build.
unset SNAPOLEON_SOKOL_PACKS

plist="$app/Contents/Info.plist"
cp packaging/macos/Info.plist "$plist"
pb() { /usr/libexec/PlistBuddy -c "$1" "$plist" >/dev/null 2>&1 || true; }
set_key() { pb "Delete :$1"; pb "Add :$1 string $2"; }
set_key CFBundleIdentifier app.snapoleon
set_key CFBundleName Snapoleon
set_key CFBundleDisplayName Snapoleon
set_key CFBundleExecutable snapoleon
set_key CFBundleIconFile snapoleon.icns
set_key CFBundlePackageType APPL
set_key CFBundleInfoDictionaryVersion 6.0
set_key CFBundleShortVersionString "$version"
set_key CFBundleVersion "$version"

identity="${SNAPOLEON_SIGN_IDENTITY:-}"
if [[ -z "$identity" ]] && grep -q '"Snapoleon Local Signing"' < <(security find-identity -v -p codesigning 2>/dev/null); then
  identity="Snapoleon Local Signing"
fi
if [[ -n "$identity" ]]; then
  echo "signing with \"$identity\""
  codesign --force --options runtime --timestamp=none --identifier app.snapoleon \
    --entitlements packaging/macos/entitlements.plist --sign "$identity" "$app"
else
  echo "signing ad-hoc: permissions will have to be granted again after every rebuild" >&2
  echo "(run packaging/macos/make-signing-identity.sh once to avoid that)" >&2
  # The hardened runtime as in the release build, so a local build behaves like a shipped one.
  codesign --force --options runtime --identifier app.snapoleon \
    --entitlements packaging/macos/entitlements.plist --sign - "$app"
fi
codesign --verify --strict "$app"
codesign -d -r- "$app" 2>&1 | sed -n 's/^designated => /designated requirement: /p'

# Only the GUI owns the IPC socket. A process name or LaunchServices registration
# can also belong to a long-running MCP server, including one from a previous build.
# Install and launch helpers must never enter a developer's view harness.
unset SNAPOLEON_DEV SNAPOLEON_DEV_SHOT SNAPOLEON_DEV_FOREGROUND SNAPOLEON_DEV_SHARED_DATA
was_running=0

# After a swap an older process can still report the installed path. Match the
# GUI's IPC PID to the executable inode, even when both builds have the same version.
gui_pid() {
  local pid exe
  pid="$(plutil -extract app.pid raw - <<<"$1")" || return 1
  exe="$(plutil -extract app.exe raw - <<<"$1")" || return 1
  [[ "$exe" == "$2" && "$pid" =~ ^[1-9][0-9]*$ ]] || return 1
  /usr/sbin/lsof -nP -a -p "$pid" -d txt -Fp -- "$exe" | grep -Fx "p$pid" >/dev/null || return 1
  printf '%s\n' "$pid"
}

stop_app() {
  local cli="$app/Contents/MacOS/snapoleon" report pid
  report="$("$cli" doctor --json)"
  [[ $(plutil -extract app.running raw - <<<"$report") == false ]] && return 0
  if ! pid="$(gui_pid "$report" "$1/Contents/MacOS/snapoleon")"; then
    echo "Cannot confirm the running GUI belongs to $1. Save your work and quit Snapoleon before retrying." >&2
    return 1
  fi
  # IPC quit bypasses the editor and guide windows' unsaved-changes prompts.
  if [[ "$restart_running" != 1 ]]; then
    echo "Snapoleon is running from $1. Save and close your work, then quit Snapoleon and retry." >&2
    echo "To allow a restart after saving, add --restart-running. Unsaved edits will be discarded." >&2
    return 1
  fi
  was_running=1
  "$cli" quit
  # Quit acknowledges before closing windows, saving recordings and releasing the socket.
  for ((i=0; i<150; i++)); do
    if ! ps -p "$pid" -o pid= >/dev/null; then
      # Another client may have reopened the app while we waited. The
      # caller only authorized us to quit the instance we just checked.
      report="$("$cli" doctor --json)"
      [[ $(plutil -extract app.running raw - <<<"$report") == false ]] && return 0
      echo "Another GUI is answering IPC. Leaving $1 in place." >&2
      return 1
    fi
    sleep 0.2
  done
  echo "Snapoleon (PID $pid) is still exiting. Leaving $1 in place." >&2
  return 1
}

launch_app() {
  local cli="$1/Contents/MacOS/snapoleon" report
  # The executable goes through LaunchServices with -n only when no GUI answers IPC.
  shift
  "$cli" "$@"
  report="$("$cli" doctor --json)"
  if ! gui_pid "$report" "$cli" >/dev/null; then
    echo "Cannot confirm that the new GUI for $cli answered IPC." >&2
    return 1
  fi
}

reset_permissions() {
  [[ "$reset" == 1 ]] || return 0
  for service in ScreenCapture Accessibility ListenEvent Microphone; do
    tccutil reset "$service" app.snapoleon >/dev/null 2>&1 || true
  done
  # The app remembers that it asked (TCC cannot say so); without this it offers System Settings instead of Allow.
  for key in SnapoleonAskedScreenRecording SnapoleonAskedAccessibility; do
    defaults delete app.snapoleon "$key" >/dev/null 2>&1 || true
  done
  echo "reset Screen Recording, Accessibility, Input Monitoring and Microphone for app.snapoleon"
}

if [[ "$install" == 1 ]]; then
  # Stage on the destination volume before requesting a quit. A failed copy
  # must not leave the CLI shim pointing at a half-written application.
  destination="$(mktemp -d /Applications/.snapoleon.XXXXXXXX)"
  ditto "$app" "$destination/Snapoleon.app"
  codesign --verify --strict "$destination/Snapoleon.app"
  stop_app "$installed"
  if [[ -e "$installed" ]]; then mv "$installed" "$destination/previous.app"; fi
  mv "$destination/Snapoleon.app" "$installed"
  reset_permissions
  # One registered app.snapoleon only: `open -b`, snapoleon:// links, notifications and the rows in System Settings
  # otherwise pick whichever copy LaunchServices saw last (this build folder, a mounted DMG).
  "$lsregister" -u "$app" >/dev/null 2>&1 || true
  "$lsregister" -u "$built" >/dev/null 2>&1 || true
  "$lsregister" -u /Volumes/Snapoleon/Snapoleon.app >/dev/null 2>&1 || true
  rm -rf "$app"
  "$lsregister" -f "$installed"
  if [[ "$run" == 1 ]]; then
    launch_app "$installed"
  elif [[ "$was_running" == 1 ]]; then
    launch_app "$installed" --background
  fi
  echo "installed $installed"
else
  if [[ "$run" == 1 ]]; then stop_app "$built"; fi
  if [[ -e "$built" || -L "$built" ]]; then
    require_idle_bundle "$built"
    mv "$built" "$stage/previous.app"
    # A worker may have started between inspection and rename. Recheck
    # the same inode while the old launch path is unavailable.
    require_idle_bundle "$stage/previous.app"
  fi
  mv "$app" "$built"
  reset_permissions
  if [[ "$run" == 1 ]]; then
    launch_app "$built"
    echo "running $built"
  else
    echo "built $built"
  fi
fi
