# Changelog

All notable changes to Snapoleon. Versions follow [Semantic Versioning](https://semver.org).

## [0.6.4] - 2026-12-30

### Window capture for MCP clients

- On Windows and Linux, `capture_window` now takes a fresh snapshot of the requested window even if a client sends `live: true`. The response reports `source: "snapshot"`. The same region, privacy masks and comparison options apply.
- The server describes streaming and the `watch_window` default for the current host. macOS 14 and later keep ScreenCaptureKit streaming.
- On X11, Snapoleon can find windows by title when an application only sets the older WM_NAME property.

Reconnect MCP clients after upgrading. This release includes [0.6.2](https://github.com/EmpyEmpt/snapoleon/releases/tag/v0.6.2), with Windows Sokol OCR, safer file saves and fixes for masked frames and closed pipes. Windows installers are unsigned. The Mac app has an ad hoc signature.

## [0.6.2] - 2026-12-29

### Windows OCR

- Read 16 languages offline on CPU with [Sokol OCR](https://github.com/EmpyEmpt/snapoleon/blob/v0.6.2/docs/SOKOL.md). Select **Sokol OCR** or **Sokol + Windows** in **Settings → Text and AI**, or use `snapoleon ocr panel.png --engine sokol`. Video search follows your selection. Existing preferences and automatic redaction keep their regular reader.
- Both Windows readers correct dark fringes around small GDI text and skip the correction when compression has blurred the edges. Windows native OCR also recovers split terminal rows and punctuation, and handles accented vowels better when combining language packs. Review commands and mixed-script paths before using them.

### Saved frames and files

- Adding masks to a saved MCP observation preserves its OCR engine and previous masks. A masked search reads the new pixels, keeps a usable capture ID and rejects incompatible comparisons.
- Image, project and settings saves use private temporary files. Exporting an image leaves existing `.part` files alone.
- Pipeline JSON stays parseable when a step reads text or decodes a QR code. Closed output pipes report an I/O error without a panic.
- Explicit PNG previews now render offscreen on Windows and Linux as well as macOS. Invalid inputs and failed writes return an error status.

### Linux

- AppImage commands now read and save relative paths in the directory you started from. Previously, a file could disappear when the temporary AppImage extraction was removed.
- OCR and translation settings show language names in the interface language, even when the computer lacks fonts for the selected script.

Reconnect MCP clients after upgrading. Windows installers are unsigned. The Mac app has an ad hoc signature.

## [0.5.0] - 2026-12-29

### Screen access for agents

- Call `look` to read visible text and native controls in one observation. Search that same frame with `find`, ask for a matching crop or follow what changed without taking over the desktop.
- A saved observation now keeps its OCR engine when you search it. You can still request a different one. `get_capture` and `pin_capture` both accept `capture_id`.
- Text and automatic masking run on workers so the MCP connection can respond during model preparation. Check readiness with `profile`. The first accurate Vision read can still take several seconds.
- On macOS, automatic masking with Vision now reports slow preparation after one second and limits the privacy scan to five seconds per image. It withholds the image on failure. Check `profile` and retry with masking enabled.

### Local OCR on macOS

- The universal app includes [Sokol OCR](https://github.com/EmpyEmpt/sokol-ocr) with 24 languages. Choose **Sokol OCR** in **Settings → Text and AI**, pass `--engine sokol` on the command line or use `"engine":"sokol"` in MCP. Existing engine preferences are preserved.
- Find text on screen, select words or columns and copy text, code or a table. Sokol also returns word boxes and language estimates to agents.
- Repeated observations can reuse unchanged text. `profile` reports the status of the embedded model and multilingual readers separately.

### Capture and recording

- Recording, video export and pipeline masking include additional safeguards for private content. A later mask cannot change an earlier save or upload. Apply masks before sharing.
- macOS video seeking releases decoded surfaces after each operation. Developer previews render offscreen unless explicitly opened. Local installs leave a running editor alone unless a restart is requested.

Reconnect MCP clients after upgrading. See the [MCP guide](https://github.com/EmpyEmpt/snapoleon/blob/v0.5.0/docs/MCP.md), [Mac OCR guide](https://github.com/EmpyEmpt/snapoleon/blob/v0.5.0/docs/SOKOL.md) and [installation instructions](https://github.com/EmpyEmpt/snapoleon/blob/v0.5.0/docs/INSTALL.md).

## [0.4.0] - 2026-12-27

### Observe a window in one request

- Use `watch_window` to wait for text, a dialog, an error, a change or a stable result. Keep recent frames,
  cancel a pending request, or ask for just the changed regions. `capture_windows` takes up to six window IDs.
- `inspect_window` reads native controls on macOS and Windows. Find controls by role or label, number them
  on a preview, or retrieve a crop. Window captures include mappings between preview, source and desktop pixels.
- Zoom in on stored images, search OCR words and lines, compare captures, or pin a baseline for up to an hour.
  The connection keeps 16 recent unpinned frames, with a shared memory limit. Repeat requests reuse OCR and previews.
- Request metadata, text or a file without an inline preview. Mask sensitive areas before storing or returning
  a capture. Automatic detection is optional and can miss secrets. A stage profile helps diagnose latency.

### Platform changes

- macOS 14 and later can stream a background window with `live: true`. Streams expire after ten idle seconds.
  Standalone OCR runs off the request loop. Vision has a fast mode and a correction for isolated middle dots.
  Window diffs suppress translucent corner noise by default. Threshold zero compares every channel exactly.
- Windows now reports the owner control's top-level window and separate window and monitor scale factors.
  `list_windows` can group menus and dialogs by root owner. Window capture follows compositor updates for up
  to 50 ms after the first frame to pick up late-rendered content in covered windows.

Restart your MCP connection after updating. See the [MCP guide](https://github.com/EmpyEmpt/snapoleon/blob/v0.4.0/docs/MCP.md)
for examples, privacy limits and platform support.

## [0.3.1] - 2026-12-16

- On Windows, `doctor` and MCP `permissions` now flag noninteractive sessions. If an SSH shell or service
  can list a monitor but cannot access its pixels, capture explains where to run Snapoleon.
- The server container build keeps its installed Rust toolchain and Linux target.

See [0.3.0](https://github.com/EmpyEmpt/snapoleon/releases/tag/v0.3.0) for Windows installer, PowerShell,
window capture and scaling changes. Restart terminals and agent hosts to pick up the new PATH entry.

## [0.3.0] - 2026-12-16

### Windows

- Setup puts Snapoleon on PATH. Restart terminals and agent hosts after updating. `snapoleon install-cli`
  repairs the user entry. `doctor` reports the OS build and warns if an older copy runs first.
- PowerShell waits for `snapoleon.exe` and receives its output and exit code. Desktop shortcuts start
  `snapoleon-gui.exe`, which opens the app without a console.
- Window capture now waits for the compositor, checks frame bounds and refuses fully transparent images.
  A failed window grab never returns a crop of the desktop. Window-only screenshots require Windows 10 1903 or later.
- Window lists include transient menus and owned dialogs, their owners, display scale and physical and logical bounds.
  See [Windows coordinates](https://github.com/EmpyEmpt/snapoleon/blob/v0.3.0/docs/CLI.md#windows-menus-dialogs-and-scaling).

### Command line and MCP

- Use `snapoleon capture --window-id ID` to target the exact window from `snapoleon list windows`.
  Captures include the window details when available. Closed IDs give a clear hint to refresh the list.
- Empty window names, malformed MCP IDs and conflicting pipeline output options are rejected.
- The macOS dev harness keeps demo data outside the signed app and separate from the normal profile.

## [0.2.1] - 2026-10-26

- The macOS disk image, the Windows installer and the MSI no longer ask you to accept a license before installing.

## [0.2.0] - 2026-10-26

The macOS release: Snapoleon now runs on a Mac the way a Mac app should, and a lot of rough edges are gone on every
platform.

### macOS

- **Screenshots work.** Capture now uses ScreenCaptureKit. Before, macOS 15 and newer handed back only the
  wallpaper. Colors are correct on P3 and other wide-gamut displays, Retina captures keep their size, and setups
  with displays of different resolutions put every window and selection on the right screen.
- **Permissions stick.** The app is signed with a stable identity, so a Screen Recording grant is remembered.
  Setup shows what is granted, opens the right System Settings page and offers to reopen the app when macOS
  needs that. It picks up where it left off after macOS restarts it.
- **The capture overlay can never get stuck.** Escape, the capture shortcut again, or switching apps always closes
  it, and the app you were in gets the keyboard back. A macOS permission alert is never covered.
- **Default shortcuts no longer clash with the system's own screenshot keys.** Region capture is now ⇧⌘2, all
  screens ⇧⌘1, window ⌥⇧⌘2. Old defaults are moved automatically; shortcuts you picked yourself are kept.
- **Real notifications** with the Snapoleon icon, a thumbnail, and Open / Show in Finder buttons. Clicking one opens
  the capture.
- **Native windows**: standard title bar buttons, rounded corners, full screen, an app menu with ⌘, ⌘W ⌘M ⌘Q and
  a working Edit menu. A Dock icon appears while a window is open.
- The menu bar icon follows the light or dark menu bar, its menu shows keyboard shortcuts and your recent captures,
  and it can be opened with VoiceOver.
- Opening Snapoleon again from Finder or Spotlight shows the Library; `snapoleon://` links and `.snap` files open
  in the running app.
- Launch at login uses the system Login Items. Drag captures out of the Library into other apps. Copied images
  paste at their on-screen size. Saved images carry their resolution.
- Text recognition is ready within seconds of launch instead of taking half a minute the first time.
- Hide desktop icons no longer restarts Finder.

### Everywhere

- Dropdowns and menus stay inside their window, flip upward when there is no room, and scroll when long.
- Settings: clicking the section you are in takes you back to its top; pages remember their own scroll position;
  rows rearrange instead of overlapping in narrow windows; a new **Interface size** setting scales every window.
- Hotkeys: duplicates are refused with a clear message and a Replace button; conflicts with system shortcuts get a
  warning and a button to the system's keyboard settings.
- Escape on an open list closes only the list, not the window.
- Text annotations can have an outline, so they stay readable on busy screenshots. Annotations are kept inside
  the picture.
- A notice after an unexpected quit, with the crash report.
- Accessibility: buttons and settings have names for VoiceOver, Narrator and UI automation.
- Russian translation pass: shorter notices, localized units.

### Command line and AI agents

- New `snapoleon doctor` shows versions, paths, the running app and every permission; `snapoleon list` shows
  monitors and windows with the indexes capture options take; `capture --json`.
- On macOS, captures from a terminal or the MCP server go through the running app, so they use its permissions.
- `snapoleon install-cli`, also in Settings > Advanced, puts the `snapoleon` command on PATH on a Mac.
- MCP: full-resolution output to a file and documented coordinates.

### For developers

- Rust 1.95 or newer; macOS 14 or newer.
- `packaging/macos/bundle.sh` builds a signed app bundle that keeps its permissions across rebuilds; see
  `docs/MACOS.md`. `AGENTS.md` explains how coding agents build, run and check the UI.
- The release workflow signs the macOS app (ad-hoc without a certificate) and stamps the version into the binary.

## [0.1.0-1] - 2026-10-20

First preview build.
