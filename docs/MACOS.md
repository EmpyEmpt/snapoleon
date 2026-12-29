# Developing on macOS

Snapoleon needs macOS 14 Sonoma or newer, on Apple Silicon or Intel. This page is for people building it: how to
get a build that macOS treats as a real app, how to reset its privacy permissions, and how to look at the UI from a
script or an agent. Users read [INSTALL.md](INSTALL.md).

## Sokol OCR

Cargo fetches the pinned [Sokol OCR](https://github.com/EmpyEmpt/sokol-ocr) revision
when resolving dependencies. A plain macOS build embeds the 16-language reader in
the executable. The [bundle command](#build-run-install) also stages the Core ML
readers for the other eight languages before signing. See [Sokol in Snapoleon](SOKOL.md)
for language coverage and engine selection.

To check a local bundle without installing or opening a window, run its executable
directly. Replace `panel.png` with an existing image.

```sh
B=target/macos/Snapoleon.app/Contents/MacOS/snapoleon
"$B" doctor --json
"$B" ocr panel.png --engine sokol --profile
```

`ocr.sokol_languages` reports configured coverage. The OCR result shows which
engine read the image. Reading a file requires no Screen Recording permission.

### Desktop OCR settings

Open **Settings > Text and AI > Text recognition > Recognition engine**.

| Choice | How it reads text on this Mac |
|---|---|
| **Automatic** | The default. Try Vision, then Tesseract and the built-in engine on failure. |
| **Sokol OCR** | Use the local Sokol reader. The language row shows its configured coverage. |
| **Sokol + Vision** | Use Sokol for supported language preferences. Vision handles unsupported preferences, empty reads, errors and low-confidence reads once ready. |
| **System engine**, **Tesseract**, **Built-in** | Choose a specific regular engine and turn off Sokol. |

Choosing a Sokol mode preserves the previous regular engine for automatic redaction. **Sokol OCR**
also preserves the saved language choices while hiding the selectors. Under **Engines on this computer**,
**Included** means this build contains Sokol. **Available** means the model loaded in this app
process. See [per-request overrides](CLI.md#choosing-an-ocr-engine) for the CLI and MCP.

The embedded model reads English, Russian, Spanish, French, German, Portuguese, Italian, Dutch,
Turkish, Polish, Ukrainian, Vietnamese, Indonesian, Czech, Swedish and Romanian. The multilingual
build includes separate Core ML readers for Chinese, Japanese, Korean, Arabic, Hindi, Bengali,
Thai and Hebrew. The app and MCP server can prepare those readers in the background
when Sokol is selected. The first read may still take several seconds.

A packaged copy looks in `Contents/Resources/SokolPacks`. To use another trusted pack
directory or supply one to a bare executable, set `SNAPOLEON_SOKOL_PACKS` to its absolute
path before starting the process. An explicit empty value selects only the embedded weights.

A whole-image multilingual read also checks rotated and stacked text.
Set `SNAPOLEON_SOKOL_ANGLES=0` to disable this, or `=1` to enable it
in an embedded build. Incremental, literal and single-line requests retain their original
geometry. These choices do not change the separate privacy scan.

An uncertain automatic result can carry `provisional: true` while Vision is cold. The persistent
app and MCP prepare Vision in the background. A one-shot CLI process exits with the provisional
result. Select the native engine to require a system review immediately.

### After an upgrade

For a local Sokol recognizer, use **Sokol OCR** or `--engine sokol`. The app carries
its own model weights. A macOS update can still change device selection, invalidate a compiled
Core ML cache, or alter how an app draws text. Sokol's automatic device selection can recover to
its CPU backend if acceleration fails. The recognizer remains Sokol.

Keep a representative PNG from before the update. Compare the same pixels, text, reading order and
boxes with the [profiled CLI](CLI.md#choosing-an-ocr-engine). Record the model revision and
`profile.active_device` alongside the OS build. For an independent check using the embedded CPU
implementation, run `SNAPOLEON_SOKOL_PACKS= SOKOL_DEVICE=cpu snapoleon ocr panel.png --engine sokol --profile`.
The override applies to that process. Verify a fresh capture separately to catch rendering changes.

## Why a plain `cargo run` is not enough

macOS decides privacy questions (Screen Recording, Accessibility, Input Monitoring, Microphone) per app, and it
identifies the app by two things:

- **The responsible process.** A program started from Terminal, iTerm, an editor's terminal or an agent host is
  checked as part of that app. `cargo run -p snapoleon` therefore captures with *Terminal's* Screen Recording
  permission, and the prompts name Terminal. Only a copy started through LaunchServices (Finder, the Dock, `open`,
  a login item) is its own responsible process.
- **The code signature.** A grant is stored against the app's designated requirement. An ad-hoc signature is a
  requirement on the code hash, so every rebuild looks like a new app and the old switch in System Settings stops
  working. A certificate gives `identifier "app.snapoleon" and certificate leaf = ...`, which stays the same.

The bundle also carries what macOS reads from `Info.plist`: the bundle id `app.snapoleon`, the usage strings shown in
permission prompts, the `snapoleon://` scheme, `LSUIElement` (menu bar app) and `LSMinimumSystemVersion`.

Use the [offscreen dev harness](APP.md#dev-harness) for UI previews and
the bundle below whenever capture, permissions, notifications, hotkeys or URL handling are involved.

## Setup

```sh
xcode-select --install                     # C toolchain, codesign
brew install nasm                          # assembly in the codec and crypto dependencies
python3 --version                          # required for the macOS packaging tools
rustup update stable                       # Rust 1.95 or newer
rustup component add rust-docs             # standard library license texts for the bundle
SNAPOLEON_SIGN_IDENTITY=- packaging/macos/bundle.sh   # local ad hoc build, no install
```

For repeated local installs, the optional `packaging/macos/make-signing-identity.sh` creates
“Snapoleon Local Signing” in your login keychain. It asks for your password to trust the certificate on
this Mac. A stable identity helps preserve macOS privacy grants across rebuilds. It does not provide
Apple notarization. Verify any keychain prompt before allowing access.

## Build, run, install

```sh
packaging/macos/bundle.sh --debug --install   # build, bundle, sign, replace /Applications/Snapoleon.app
packaging/macos/bundle.sh --debug --run       # build and open target/macos/Snapoleon.app without installing
packaging/macos/bundle.sh                     # release build, bundle only
```

Debug and release builds share `target/macos/Snapoleon.app`. A bundle-only build
leaves the running GUI, CLI and MCP servers alone. It refuses to replace their
bundle if the executable is in use or the check fails. To build alongside it,
choose another target directory, for example

```sh
CARGO_TARGET_DIR=target/side packaging/macos/bundle.sh --debug
```

The new bundle is `target/side/macos/Snapoleon.app`. A separate installed copy
in `/Applications` does not block the build. An active MCP server at the build
path prevents replacement even with `--run --restart-running`.

The local bundle and the universal release both use `packaging/macos/stage-sokol.sh`.
It finds Sokol in Cargo's locked dependency graph and stages the reader files,
`SokolBuild.json` and `Notices/` under `Contents/Resources` before signing. Leave
`SNAPOLEON_SOKOL_PACKS` unset for all 24 languages. To override the bundled
readers, set it to a pack directory accepted by the pinned Sokol release.
For a smaller build with the 16 embedded languages,
use `SNAPOLEON_SOKOL_PACKS= packaging/macos/bundle.sh --debug`.

`bundle.sh` signs with `$SNAPOLEON_SIGN_IDENTITY`, else "Snapoleon Local Signing" when it exists, else ad-hoc (with a
warning: permissions then have to be granted again after every build). It always signs with the hardened runtime and
`packaging/macos/entitlements.plist`, like a release, and builds with `MACOSX_DEPLOYMENT_TARGET=14.0`.

`--install` and `--run` stop if the desktop app is running. **Save and close any edits,
export step guides and finish recordings** before quitting the app and retrying.
Both commands check for a running GUI over IPC before resetting permissions or replacing the bundle.

To let the installer restart a running GUI after you have saved your work, use

```sh
packaging/macos/bundle.sh --install --restart-running
```

`--restart-running` allows `snapoleon quit` over IPC. **Unsaved work can be lost**
because this bypasses the editor and step guide confirmation dialogs. The installer
uses the GUI's IPC reply and `lsof` to check that its PID has the target executable
loaded. A running copy from an earlier swap can report the same path while using
a different file. The installer stops before replacement if the check fails, the
GUI takes longer than 30 seconds to exit after acknowledging the quit request,
or another GUI answers IPC when the old one exits.
An install restarts a previously running GUI with `--background`. A closed app stays
closed. Adding `--run` explicitly opens the resulting app in the foreground.

An install leaves existing `snapoleon mcp` processes running. Reconnect your client
to use the updated binary. When no GUI answers IPC, the launcher requests a new
instance with `open -n` to avoid LaunchServices error `-600` from an old worker.
After launch the installer checks that the responding GUI has loaded the new executable.
The installer unregisters the build copy and a mounted
`/Volumes/Snapoleon` DMG from LaunchServices, so only `/Applications/Snapoleon.app` answers to `app.snapoleon`
(`open -b`, `snapoleon://` links, notifications and System Settings otherwise pick whichever copy they saw last).

The app is a single instance and owns the global hotkeys. Run one copy at a time; a second launch hands its
arguments to the first and exits.

## Permissions

Check what the app and your terminal have:

```sh
/Applications/Snapoleon.app/Contents/MacOS/snapoleon doctor
```

It prints the executable, bundle, designated requirement, the app it was started from, and a table of the four
permissions for this process and for the running app (asked over IPC).

Start over, as a new user would see it:

```sh
packaging/macos/bundle.sh --debug --install --reset-permissions
# or by hand:
tccutil reset ScreenCapture app.snapoleon
tccutil reset Accessibility app.snapoleon
tccutil reset ListenEvent app.snapoleon     # Input Monitoring
tccutil reset Microphone app.snapoleon
defaults delete app.snapoleon SnapoleonAskedScreenRecording   # the app's memory that it asked
defaults delete app.snapoleon SnapoleonAskedAccessibility
```

After granting Screen Recording macOS offers Quit & Reopen; capture works in the reopened app. If a switch in System
Settings is on but `doctor` says no, the grant belongs to an older signature: remove the entry with the minus button
and grant it again.

## Command line and MCP from a terminal

OCR of an existing file needs no Screen Recording permission. For screenshots, macOS checks the
app that started the CLI or MCP server. Without a grant, a CLI capture can start the bundled app in
the background and relay the grab. MCP can relay a snapshot through an already running app.
[Live streams](MCP.md#live-frames-and-permissions) require the host's own grant.

Reconnect the client after an installation to load the new executable. The current server
refreshes saved OCR and privacy preferences between requests. Check `tools/list` for
`engine` and `line` on `ocr_image`.

Put a `snapoleon` command on your PATH with `snapoleon install-cli` (or Settings > Advanced > Command line tool). It
writes a two-line script that `exec`s the binary inside the bundle. Do not symlink the executable: a symlinked binary
runs without its bundle.

## Looking at the UI from a script or an agent

Use the [dev harness](APP.md#dev-harness). This command saves a PNG without creating a native window,
activating an application or requiring access to the desktop.

```sh
SNAPOLEON_DEV=settings SNAPOLEON_DEV_SHOT="$TMPDIR/snapoleon-settings.png" cargo run --locked -p snapoleon --bin snapoleon
```

Read the output file directly. If rendering fails, inspect the diagnostic and fix the fixture.
Agents must preserve focus and avoid launching or driving an interactive app.

Window lists from the window server include an untitled, invisible 500x500 window owned by Snapoleon at the bottom-left
of the main screen. It is `TUINSWindow`, the text input system's cursor accessory (the input source and Caps Lock
indicator) that macOS creates for every app with a text field. It is harmless; `snapoleon list windows` and the MCP
`list_windows` leave it out.

## Logs

| Run | Log |
|---|---|
| The installed app | `~/Library/Application Support/app.Snapoleon.Snapoleon/logs/snapoleon.log` |
| The dev harness | `target/debug/data/logs/snapoleon.log` (portable data next to the binary) |
| Headless commands | standard error only |

`log stream --predicate 'subsystem == "com.apple.TCC"' --info` shows the privacy decisions macOS makes as they happen.

## Releases

`.github/workflows/release.yml` builds a universal binary and packages it with cargo-packager. With the Apple
secrets it signs with the Developer ID (hardened runtime, entitlements) and notarizes the app and the DMG; without
them it signs ad-hoc as `app.snapoleon`, so the Info.plist is still bound. Either way the workflow checks the signature
before it publishes.
