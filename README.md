<p align="center">
  <img src="assets/brand/snapoleon-128.png" width="112" alt="">
</p>

<h1 align="center">Snapoleon</h1>

<p align="center">
  <b>One key. Drag. Done.</b><br>
  A fast, private screenshot and screen recording app for macOS, Windows and Linux.
</p>

<p align="center">
  <a href="https://github.com/EmpyEmpt/snapoleon/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/EmpyEmpt/snapoleon?label=download&color=5b6cff"></a>
  <img alt="Platforms" src="https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-1d2130">
  <a href="#license"><img alt="License" src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-1d2130"></a>
  <img alt="Written in Rust" src="https://img.shields.io/badge/100%25-Rust-b7410e">
</p>

<p align="center">
  <a href="#download">Download</a> ·
  <a href="#what-it-does">Features</a> ·
  <a href="#getting-started">Getting started</a> ·
  <a href="#for-power-users-and-ai-agents">CLI and MCP</a> ·
  <a href="docs/INSTALL.md">Install guide</a>
</p>

<p align="center">
  <img src="docs/images/editor.png" width="860" alt="The Snapoleon editor with arrows, a highlight, numbered steps, a callout and a blurred API key on a dashboard screenshot">
</p>

Snapoleon is a screenshot tool that stays out of your way. Press a shortcut, drag over what you want, and a small
toolbar appears right under your selection: copy it, save it, mark it up, pin it on top of your other windows, read
the text in it or record that area as a video. Screen recognition and copying run locally. Uploads and translation
use services you configure.

It is a single small native app, written entirely in Rust. No Electron, no browser engine, no background services.

## Download

| | |
|---|---|
| **macOS** 14 Sonoma or newer, Apple Silicon and Intel | [`Snapoleon-…-macos-universal.dmg`](https://github.com/EmpyEmpt/snapoleon/releases/latest) |
| **Windows** 10 1809 or newer, x64 and Arm | [`setup.exe`](https://github.com/EmpyEmpt/snapoleon/releases/latest) (no admin rights needed), `.msi` for IT, or a portable `.zip` |
| **Linux** x86_64 and aarch64 | [`AppImage`](https://github.com/EmpyEmpt/snapoleon/releases/latest), `.deb` or `.tar.gz` |

All files are on the [latest release](https://github.com/EmpyEmpt/snapoleon/releases/latest) page, with a
`SHA256SUMS` file to check them against.

> [!NOTE]
> The builds are not signed by Apple or Microsoft yet. On a Mac, the first time you open Snapoleon go to
> **System Settings > Privacy & Security** and click **Open Anyway**. On Windows, click **More info > Run anyway**
> in the SmartScreen prompt. The [install guide](docs/INSTALL.md) has the details.

## What it does

### Capture anything in two seconds

- **Region, window, whole screen, or one button.** The screen freezes the moment you press the shortcut, so menus
  and tooltips stay put while you aim. Hover a window to grab it whole, press **F** for the full monitor.
- **An instant toolbar** under the selection: Copy, Save, Edit, Pin, Upload, Find, Recognize text, Scan QR, Redact, Record.
- **Pixel-precise** with a magnifier, crosshair and live color readout. Arrow keys nudge the selection.
- **Scrolling capture** for long pages, **delayed capture** with a countdown, a color picker and an on-screen ruler.
- **Retina-correct.** Copies and saved files keep their real size, so a capture pastes into a chat or a document at
  the size you saw it.

### Mark it up

The editor has what you reach for every day: arrows, boxes, highlighter, text, numbered steps, callouts, spotlight,
magnifier, stamps, crop, and a blur or pixelate brush for things nobody should see. Edits stay editable: save a
`.snap` project and change it later. **Beautify** adds a background, padding and shadow in one click for screenshots
that go into docs, slides or social posts.

### Find it again

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/images/library-light.png">
    <img src="docs/images/library.png" width="760" alt="The Snapoleon library with screenshots grouped by app and filters for screenshots, recordings and favorites">
  </picture>
</p>

Every capture lands in the **Library**. Search it by the text inside the pictures, by the app or window it came
from, by the web address, or by tag. Filter by date, mark favorites, drag a capture straight into another app, and
let old captures clean themselves up after a while if you like.

### Read the text in a picture

<p align="center">
  <img src="docs/images/text.png" width="520" alt="Recognized text from a screenshot in English and Russian, with the links it contains">
</p>

Choose **Find and select on screen** from the tray to search a frozen snapshot of your displays.
You can assign a global shortcut in **Settings → Hotkeys**. To search just one area, select it
during a region capture and press **Cmd/Ctrl+F**. In the search field, **Enter** and **Shift+Enter**
move between matches. Reopen Find to read a changed screen.

Click a word, double-click a line or drag through text. Hold **Option** on Mac or **Alt** on Windows and Linux
while dragging to select a rectangular block. **Code** estimates indentation. When Snapoleon detects a table,
choose **Table** for spreadsheet cells or **Markdown** for a text table. Check the preview and press
**Cmd/Ctrl+C** to copy. Recognition runs locally.

For changing text such as subtitles, choose **Translate on screen** and draw a box inside one window.
**Translate** sends the selected text once to the configured translation service. **Go live** opens a movable
translation pin over the source and sends the initial text and changes it detects in that box. The same window can
show new content, so pause or close the pin before switching tabs or documents. Moving or resizing the
source window stops updates. QR codes and barcodes have a separate scan action.

### Record your screen

Record an area or a whole screen to **MP4, GIF or WebP**, with your microphone if you want it, plus highlighted
clicks and the keys you press. Trim the result and export it to fit a size limit, like the one in your chat app.

### Private by default

- Choose where to upload images and which service, if any, can translate text.
- Automatic redaction finds email addresses, card numbers, API keys and tokens and blurs them for you, and can be
  forced on before anything is uploaded.
- Passwords and tokens are kept in the system keychain, never in a settings file.
- AI features (alt text, smart names, translation) are off by default and point at local models such as Ollama or
  LM Studio when you turn them on.

### Share when you want to

Upload to your own S3-compatible storage (AWS, Cloudflare R2, MinIO, Backblaze B2, Yandex Cloud, Cloud.ru and
others), FTP and FTPS servers, WebDAV, a synced folder, Imgur, Telegram, Dropbox, Google Drive, OneDrive, Box or Yandex
Disk. ShareX custom uploaders (`.sxcu`) import as they are. Links can be shortened and copied as Markdown, HTML or
BBCode.

Teams can run **[snapoleon-server](server/snapoleon-server)**, a single self-hosted binary, for short links with
expiry dates, passwords, view counts and link previews that look right in chat apps.

## Getting started

1. Install Snapoleon and open it. A short setup asks for your shortcut, where to save, and the permissions it needs.
2. Press the capture shortcut and drag over part of the screen.
3. Pick an action in the toolbar, or press **Enter** to run your default (for example: edit, copy and save).

Snapoleon lives in the menu bar on a Mac and in the system tray on Windows and Linux. Click its icon for every
action, your recent captures, the Library and Settings.

| Action | macOS | Windows / Linux |
|---|---|---|
| Capture a region | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>2</kbd> | <kbd>PrtSc</kbd> |
| Capture a window | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>2</kbd> | <kbd>Alt</kbd>+<kbd>PrtSc</kbd> |
| Capture all screens | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>1</kbd> | <kbd>Ctrl</kbd>+<kbd>PrtSc</kbd> |
| Copy text from the screen | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>T</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| Pin an area on top | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>P</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> |
| Record an area | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>R</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>PrtSc</kbd> |

Every shortcut can be changed in **Settings > Hotkeys**. The Mac defaults do not collide with the system's own
screenshot keys, and Snapoleon warns you if a shortcut you pick is already taken.

<p align="center">
  <img src="docs/images/settings.png" width="640" alt="Snapoleon settings showing the hotkeys page">
</p>

On a Mac, Snapoleon needs **Screen Recording** permission to see other apps' windows; macOS asks the first time and
then wants the app reopened once. Accessibility (for snapping to buttons) and Microphone (for narration) are
optional. **Settings > Privacy** shows what is granted and fixes what is not.

## For power users and AI agents

Snapoleon is fully scriptable. Everything the app can do is also a command, and an
[MCP](https://modelcontextprotocol.io) server lets AI assistants such as Claude take and read screenshots.

```sh
snapoleon capture --region 0,0,1280,720 -o shot.png   # no UI, straight to a file
snapoleon capture --window "Safari" --copy --json     # machine-readable result
snapoleon ocr shot.png                                # print the text in an image
snapoleon qr decode shot.png --json                   # read QR codes and barcodes
snapoleon history search "invoice" --json             # search the library
snapoleon doctor                                      # versions, paths and permissions at a glance
```

Connect an assistant to the MCP server:

```sh
claude mcp add snapoleon -- snapoleon mcp
```

Use `watch_window` to wait for text or a visual change in one call, then inspect the captured frame without
moving the user's focus. See [Observing a window](docs/MCP.md) for examples, privacy controls and live capture
requirements. On macOS, ordinary screenshots can use the running app's Screen Recording permission.

To get the `snapoleon` command, use **Settings > Advanced > Command line tool** on a Mac. Windows setup
adds the command to PATH. Restart your terminal or agent host after installing.
If it is missing, check `%LOCALAPPDATA%\Programs\Snapoleon\snapoleon.exe` first. See [Windows CLI setup](docs/CLI.md#windows).
Linux packages provide the command through the package manager.
The windows are accessible too: VoiceOver, Narrator and UI agents find buttons and settings by name.

Also for automation:

- **Pipelines**: chains of steps that run after a capture (annotate, redact, recognize text, upload, copy a link),
  each bound to its own shortcut.
- **`snapoleon://` links** to start any capture from a launcher, a Shortcut or a Stream Deck button.
- **Managed settings** for organizations: turn off uploads, recording or AI, force redaction, fix retention, by
  configuration profile, Group Policy or a `policy.toml` file. See [POLICY.md](docs/POLICY.md).

Full reference: [docs/CLI.md](docs/CLI.md).

## Platform support

| | Status |
|---|---|
| macOS 14+ | Primary platform. Tested on macOS 27 on Apple Silicon. Capture uses ScreenCaptureKit. This branch adds [Sokol OCR](docs/MACOS.md#private-sokol-build) alongside Apple Vision. |
| Windows 10 1809+ / 11 | Window-only screenshots require Windows 10 1903 or newer. Tested on Windows 11 x64. The Arm build is compiled and packaged but not tested on hardware yet. |
| Linux | X11 and Wayland (through the desktop portals). Built and checked continuously; real-desktop testing is limited. Recording needs `ffmpeg`. |

Something not working on your setup? Please [open an issue](https://github.com/EmpyEmpt/snapoleon/issues) with
the output of `snapoleon doctor`.

## Build from source

This private branch needs the [sibling Sokol checkout](docs/MACOS.md#private-sokol-build).
The public clone below builds the standard release without Sokol.

You need Rust 1.95 or newer and `nasm`. Linux also needs a few development packages, listed in the
[install guide](docs/INSTALL.md#building-on-linux).

```sh
git clone https://github.com/EmpyEmpt/snapoleon
cd snapoleon
cargo run --release
```

On a Mac, `packaging/macos/bundle.sh --install` builds a proper signed `Snapoleon.app` so permissions and
notifications behave like the released app; see [docs/MACOS.md](docs/MACOS.md).

## Contributing

Bug reports, testing on Linux desktops, and translations are the most helpful right now. The app speaks English and
Russian, and adding a language needs no code: copy `locales/en`, translate, and send a pull request. Start with
[CONTRIBUTING.md](CONTRIBUTING.md); the architecture is described in [docs/SPEC.md](docs/SPEC.md) and
[docs/APP.md](docs/APP.md).

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your option.

Snapoleon uses the [Inter](https://github.com/rsms/inter) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono)
fonts (SIL Open Font License) and [Phosphor Icons](https://phosphoricons.com) (MIT), and is built on
[egui](https://github.com/emilk/egui), [winit](https://github.com/rust-windowing/winit), [wgpu](https://github.com/gfx-rs/wgpu)
and many other open-source crates. It is an independent project and is not affiliated with the makers of any other
screenshot tool.
