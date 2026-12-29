<p align="center">
  <img src="assets/brand/snapoleon-128.png" width="88" alt="">
</p>

<h1 align="center">Snapoleon</h1>

<p align="center">
  <b>Give your agent a view of one window. Keep working in another.</b><br>
  A local screenshot app, command-line tool and MCP server for macOS, Windows and Linux.
</p>

<p align="center">
  <a href="https://github.com/EmpyEmpt/snapoleon/releases/latest"><img alt="Download the latest release" src="https://img.shields.io/github/v/release/EmpyEmpt/snapoleon?label=download&color=5b6cff"></a>
  <a href="docs/MCP.md"><img alt="MCP over stdio" src="https://img.shields.io/badge/MCP-stdio-1d2130"></a>
  <a href="docs/SOKOL.md"><img alt="Sokol OCR for Windows and Mac" src="https://img.shields.io/badge/OCR-Sokol-1d2130"></a>
</p>

<p align="center">
  <a href="#download">Download</a> ·
  <a href="#connect-an-agent">Connect an agent</a> ·
  <a href="docs/CLI.md">CLI</a> ·
  <a href="docs/MCP.md">MCP tools</a> ·
  <a href="#getting-started">Shortcuts</a> ·
  <a href="#build-from-source">Build</a>
</p>

<p align="center">
  <a href="docs/images/editor.png"><img src="docs/images/agent.png" width="900" alt="Snapoleon MCP locates Load time in a dashboard screenshot and returns its center at 777, 379 using the cached OCR result."></a>
</p>

Ask an agent to **wait for an export**, **locate a label** or **read what changed** in a background
window. It can get text and coordinates, then request just the pixels it needs. You can use
the same app to annotate a screenshot, copy a table or trim a recording.

## Download

| Platform | Download 0.6.4 |
| --- | --- |
| macOS 14+ | [Universal DMG](https://github.com/EmpyEmpt/snapoleon/releases/download/v0.6.4/Snapoleon-0.6.4-macos-universal.dmg) for Apple silicon and Intel |
| Windows 10 and 11 | [x64 setup](https://github.com/EmpyEmpt/snapoleon/releases/download/v0.6.4/Snapoleon-0.6.4-windows-x64-setup.exe) · [Arm64 setup](https://github.com/EmpyEmpt/snapoleon/releases/download/v0.6.4/Snapoleon-0.6.4-windows-arm64-setup.exe) |
| Linux | [x86_64 AppImage](https://github.com/EmpyEmpt/snapoleon/releases/download/v0.6.4/Snapoleon-0.6.4-linux-x86_64.AppImage) · [Arm64 AppImage](https://github.com/EmpyEmpt/snapoleon/releases/download/v0.6.4/Snapoleon-0.6.4-linux-aarch64.AppImage) |

[All releases and checksums](https://github.com/EmpyEmpt/snapoleon/releases/latest) include
portable Windows ZIPs, an x64 MSI, Linux Debian packages and tarballs.
The Mac build has an ad hoc signature and the Windows installers are unsigned.
See the [install guide](docs/INSTALL.md) for first launch and permission prompts.

## Connect an agent

Install the app. On macOS, move it to Applications, then run one command for your client.

```sh
codex mcp add snapoleon -- /Applications/Snapoleon.app/Contents/MacOS/snapoleon mcp
```

```sh
claude mcp add snapoleon -- /Applications/Snapoleon.app/Contents/MacOS/snapoleon mcp
```

For other [MCP clients](docs/CLI.md#connect-a-client), set the command to the installed executable
and the argument to `mcp`. The client starts a local process over stdio. Reconnect after an upgrade.

### Try it on the dashboard

Save the [original dashboard screenshot](docs/images/editor.png) as `editor.png` and give your agent its absolute path. This works
without screen access. Try these two tool calls in one session. Replace `FRAME`
with the `capture_id` from the first reply. On Linux, omit `engine` to use the configured local reader.

```text
look({"path":"/path/to/editor.png","engine":"sokol"})
find({"capture_id":"FRAME","query":"Load time","crop":true,"profile":true})
```

In this example, `find` reused the first OCR result and returned a 53 × 10 pixel crop.
Here are the fields you need to locate the text in the original image.

```json
{
  "name": "Load time",
  "role": "text",
  "source": "ocr",
  "center": { "x": 777, "y": 379 },
  "estimated": true
}
```

### Watch a window

Ask the agent to list windows and verify the app, title and process before it captures anything.
Substitute the window ID and the first reply's `capture_id` below.

| Goal | MCP tool call |
| --- | --- |
| Read labels and native controls | `look({"window":3812})` |
| See only what changed | `look({"window":3812,"since":"FRAME","changes_only":true})` |
| Wait for a stable message | `watch_window({"window":3812,"wait_for":{"text":"Done","stable_ms":300},"timeout_ms":15000})` |
| Release the stream | `stop_watch({"id":3812})` |

`look` returns structured data by default. Check `source`, `estimated` and `ambiguous` before using a
position. For a watch, check `watch.matched` and `watch.timed_out`.
[Window permissions and examples](docs/MCP.md) · [Privacy masks](docs/MCP.md#mask-sensitive-areas)

## Use the command line

On macOS enable **Settings → Advanced → Command line tool**. Windows setup adds the executable
to your PATH. Restart your shell or agent host after installing.

```sh
snapoleon doctor --json
snapoleon list windows --json
snapoleon capture --window-id 4182 --format png --out - | snapoleon ocr - --engine auto --json
```

Replace `4182` with the ID from the list. This pipeline reads one window straight into OCR
without a selection overlay, clipboard change or Library entry. To keep an image, use
`snapoleon capture --window-id 4182 --out panel.png --json`.
[More commands, platforms and output formats](docs/CLI.md)

## Choose Sokol OCR on Windows or Mac

Windows builds include [Sokol OCR](https://github.com/EmpyEmpt/sokol-ocr)
for 16 languages on CPU. The Mac app includes 24 languages.
Check `ocr.sokol_compiled` with `snapoleon doctor --json`.

Read mixed scripts, copy indented code, extract table cells or search a recording by text.
Select **Settings → Text and AI → Text recognition → Recognition engine → Sokol OCR**.
A fresh profile tries system OCR first. Use `--engine sokol` for one read without changing settings.

```sh
snapoleon ocr panel.png --engine sokol --json
snapoleon ocr editor.png --engine sokol --code
snapoleon ocr grid.png --engine sokol --tsv
```

[Reader settings and screenshots](docs/SOKOL.md) · [Engine selection](docs/CLI.md#choosing-an-ocr-engine) · [Sokol benchmarks](https://github.com/EmpyEmpt/sokol-ocr/blob/main/REPORT.md)

## What stays local

Capture and recognition run on your computer. An attached agent receives the text, metadata
and images its client requests. Apply [masks](docs/MCP.md#mask-sensitive-areas) **before the first capture**
and on every new one. Review sensitive material before sharing. Automatic masking can miss text.
On Mac, prepare Vision with `profile({"prepare_ocr":"native"})` before using `privacy.auto`.
If a scan times out, retry with masking enabled.

Uploads, translation and optional AI features may send content to the services you configure.
Teams can [set policy](docs/POLICY.md) or host a [sharing server](server/snapoleon-server) for links
with passwords and expiry dates.

## Getting started

Open the app and choose a shortcut and save location. Press the capture shortcut, drag a selection
and pick an action under it. Press **Enter** to run your default action. Click the menu bar
or tray icon for the Library, Settings and other tools.

| Action | macOS | Windows / Linux |
|---|---|---|
| Capture a region | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>2</kbd> | <kbd>PrtSc</kbd> |
| Capture a window | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>2</kbd> | <kbd>Alt</kbd>+<kbd>PrtSc</kbd> |
| Capture all screens | <kbd>⇧</kbd><kbd>⌘</kbd><kbd>1</kbd> | <kbd>Ctrl</kbd>+<kbd>PrtSc</kbd> |
| Copy text from the screen | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>T</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| Pin an area on top | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>P</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> |
| Record an area | <kbd>⌥</kbd><kbd>⇧</kbd><kbd>⌘</kbd><kbd>R</kbd> | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>PrtSc</kbd> |

Change shortcuts in **Settings → Hotkeys**.

## What it does

- **Capture** an area, a window or a scrolling page. Freeze a menu, sample a color or pin a reference on top.
- **Edit** arrows, callouts, numbered steps and blur masks. Save an editable `.snap` project.
- **Find** a phrase on screen or search the Library by app, tag and text inside images.
- **Record** a region with optional narration and click highlights. Trim and export MP4, GIF or WebP.
- **Share** using your own storage or a configured provider. Import ShareX `.sxcu` uploaders.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="docs/images/library-light.png">
    <img src="docs/images/library.png" width="760" alt="The Snapoleon library with screenshots grouped by app and filters for screenshots, recordings and favorites">
  </picture>
</p>

## Platform support

| Platform | Capture and permissions |
| --- | --- |
| macOS 14+ | Grant Screen Recording to the app for ordinary captures. Live streams require access for the host. Accessibility enables native controls. [Mac setup](docs/MACOS.md) |
| Windows 10 1809+ and 11 | Window-only capture needs 1903 or later. Arm64 packages have limited hardware validation. [Windows setup](docs/CLI.md#windows) |
| Linux | X11 and Wayland via desktop portals. Window access depends on your compositor. Recording requires `ffmpeg`. [Linux setup](docs/INSTALL.md) |

If a capture fails, [open an issue](https://github.com/EmpyEmpt/snapoleon/issues) with your OS,
command and relevant details from `snapoleon doctor`. Remove private paths and window titles.

## Build from source

Use Rust 1.95 or newer and `nasm`. See [Linux dependencies](docs/INSTALL.md#building-on-linux)
or the [macOS bundle guide](docs/MACOS.md). Cargo fetches a pinned public Sokol revision.

```sh
git clone https://github.com/EmpyEmpt/snapoleon.git
cd snapoleon
cargo build --release --locked -p snapoleon
```

On macOS, run `packaging/macos/bundle.sh` to build an app with the multilingual packs and
model notices. The optional `--install` flag respects a running editor.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for builds, translations and code conventions.
[Architecture](docs/APP.md) · [Product specification](docs/SPEC.md) · [Changelog](CHANGELOG.md)

## License

Dual-licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at your option.
The original [Sokol code and weights](https://github.com/EmpyEmpt/sokol-ocr/blob/main/LICENSE) use MIT.
[Third-party notices](https://github.com/EmpyEmpt/sokol-ocr/blob/main/THIRD_PARTY.md) accompany the Mac and Windows packages.

Snapoleon uses the [Inter](https://github.com/rsms/inter) and [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono)
fonts (SIL Open Font License) and [Phosphor Icons](https://phosphoricons.com) (MIT), and is built on
[egui](https://github.com/emilk/egui), [winit](https://github.com/rust-windowing/winit), [wgpu](https://github.com/gfx-rs/wgpu)
and other open-source crates.
