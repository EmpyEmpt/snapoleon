# Developing on macOS

Snapoleon needs macOS 14 Sonoma or newer, on Apple Silicon or Intel. This page is for people building it: how to
get a build that macOS treats as a real app, how to reset its privacy permissions, and how to look at the UI from a
script or an agent. Users read [INSTALL.md](INSTALL.md).

## Private Sokol build

This branch enables the `sokol` feature of `snap-ocr` by default. Keep the matching private
`sokol-ocr` checkout beside the Snapoleon workspace. Cargo resolves this path dependency even
when preparing a build for another platform. The Snapoleon adapter runs only on macOS.

Both trees are available from the private repository. Use a fresh directory.

```sh
git clone --single-branch -b main https://github.com/EmpyEmpt/sokol-ocr.git sokol-ocr
git clone --single-branch -b private/sokol-ocr https://github.com/EmpyEmpt/sokol-ocr.git snapoleon
./sokol-ocr/tools/package-macos.sh snapoleon
```

The universal archive lands in `sokol-ocr/build`. It shares the standard application's
identifier and preferences. The build script leaves the installed app and its permissions alone.
Run the bundled `Contents/MacOS/snapoleon` directly for CLI and MCP preview work.

```text
snapoleon/Cargo.toml
sokol-ocr/Cargo.toml
sokol-ocr/training/alphabet.json
sokol-ocr/models/probe.u8
sokol-ocr/models/router.f32
sokol-ocr/models/upright.f32
sokol-ocr/models/language/
sokol-ocr/models/sokol.bin
sokol-ocr/models/sokol.mlpackage/
```

Use the complete sibling checkout, including its native sources and model assets. The two sets
of weights and the alphabet must match. The [bundle command](#build-run-install) embeds the
model. An installed copy needs neither the sibling tree nor a separate `sokol` executable.
Snapoleon still requires **macOS 14 Sonoma or newer**. The standalone engine targets macOS 12.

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
Thai and Hebrew. These reader packages are loaded only when selected. The first call can take
several seconds. A configured language indicates coverage, not a quality guarantee.

For a source build, set `SNAPOLEON_SOKOL_PACKS` to the absolute pack directory before starting
the process. A packaged copy looks in `Contents/Resources/SokolPacks`. Set the variable to an
empty value to run only the embedded weights. A whole-image multilingual read also checks
rotated and stacked text. Set `SNAPOLEON_SOKOL_ANGLES=0` to disable this, or `=1` to enable it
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
rustup update stable                       # Rust 1.95 or newer
packaging/macos/make-signing-identity.sh   # once per Mac; asks for your password to trust the certificate
```

`make-signing-identity.sh` creates a self-signed code-signing certificate, "Snapoleon Local Signing", in your login
keychain. It is only trusted on this Mac; it does not make a build distributable. If `codesign` later asks for keychain
access, choose Always Allow.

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
verifies the executable path and waits for that GUI process to exit. A different
running copy or a GUI that stays open blocks replacement. An install restarts a
previously running GUI with `--background`. A closed app stays closed. Adding `--run`
explicitly opens the resulting app in the foreground.

An install leaves existing `snapoleon mcp` processes running. Reconnect your client
to use the updated binary. LaunchServices gets `open -n` only after the IPC check,
so a stale MCP worker cannot absorb a fresh launch.
The installer unregisters the build copy and a mounted
`/Volumes/Snapoleon` DMG from LaunchServices, so only `/Applications/Snapoleon.app` answers to `app.snapoleon`
(`open -b`, `snapoleon://` links, notifications and System Settings otherwise pick whichever copy they saw last).

With the private Sokol checkout, `bundle.sh` includes the model step, alphabet and
dependency notices in `Contents/Resources/SokolBuild.json` and `Contents/Resources/Notices/`.
Set `SNAPOLEON_SOKOL_PACKS` to a trusted directory containing the complete reader set
and their source notices to bundle them under `Contents/Resources/SokolPacks/` before signing.
The running app uses that directory unless an explicit environment value overrides it.
An empty value disables automatic loading.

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
