# Notes for coding agents

Snapoleon is a screenshot, recording, OCR and sharing app in Rust: egui on its own winit shell, no async runtime.
Read [CONTRIBUTING.md](CONTRIBUTING.md) for the rules and [docs/APP.md](docs/APP.md) for the app's architecture.

## Map

| Path | What |
|---|---|
| `apps/snapoleon/src/` | the binary: `main.rs` startup and CLI dispatch, `app.rs` window registry, `routing.rs` commands, `views/<view>/` one directory per window |
| `crates/snap-engine/` | headless orchestration shared by the GUI, the CLI (`src/cli*`) and the MCP server (`src/mcp*`) |
| `crates/snap-capture`, `snap-record`, `snap-ocr`, `snap-image`, `snap-annotate` | capture, recording, OCR and codes, pixel operations, the annotation document |
| `crates/snap-platform/` | hotkeys, tray, clipboard, notifications, IPC, autostart, permissions; `src/<area>` with `cfg` per OS |
| `crates/snap-shell/`, `crates/snap-ui/` | window runtime (winit + egui, OpenGL or wgpu) and the design system |
| `locales/{en,ru}/<area>.toml` | every user-visible string |
| `packaging/`, `.github/workflows/` | installers, the macOS bundle script, CI and release |

## Build and check

```sh
cargo build -p snapoleon                       # debug; dependencies are optimized, so it runs at a usable speed
cargo clippy -p <crate> --no-deps              # warnings in code you touched must not get worse
cargo fmt --all
```

Rust 1.95 or newer. Never run `cargo clean`: the warm `target/` is what keeps builds fast. There are no unit tests by
design; check a change by building, linting and looking at the result.

## Run one view

The dev harness uses private settings in `target/debug/data` (log in `data/logs/snapoleon.log`).
Views include `overlay editor pin recorder video library text settings onboarding about steps combine diff scroll
colors`. See [docs/APP.md](docs/APP.md#dev-harness) for fixture variables. On Windows and Linux
`SNAPOLEON_DEV=<view> target/debug/snapoleon` opens a native window.

## Preserve desktop focus on every platform

Agents must use a fresh build and a private offscreen PNG. This command builds the current binary before rendering.

```sh
SNAPOLEON_DEV=settings SNAPOLEON_DEV_PAGE=hotkeys SNAPOLEON_DEV_SHOT="${TMPDIR:-/tmp}/snapoleon-hotkeys.png" cargo run --locked -p snapoleon --bin snapoleon
```

On Windows follow the PowerShell example in [docs/APP.md](docs/APP.md#dev-harness). Use `snapoleon.exe` so
the caller waits for output even over SSH. Check for exit code 0 and read the PNG directly.
For editor, overlay, pin, combine and diff views supply a synthetic `SNAPOLEON_DEV_SCREEN`, and for video
supply `SNAPOLEON_DEV_VIDEO`. Never use `SNAPOLEON_DEV_FOREGROUND` or `SNAPOLEON_DEV_SHARED_DATA` as an agent.
If a preview fails, diagnose it without launching a native window. Preserve the user's focus, keyboard, clipboard,
desktop and permissions. Never use `open`, `--run`, foreground app automation or real recording as a fallback.

## The real app (macOS)

Only install or restart the app when the user requests it. Capture, permissions, notifications, hotkeys and
`snapoleon://` links only behave like the shipped app in the signed
bundle: `packaging/macos/bundle.sh --debug --install` (details in [docs/MACOS.md](docs/MACOS.md)). The app is a single
instance that owns the global hotkeys: only one agent at a time may install, launch or drive it, and do not press its
hotkeys while someone else is using the machine. `bundle.sh --reset-permissions` or `tccutil reset ScreenCapture
app.snapoleon` starts the permission flow over. App log:
`~/Library/Application Support/app.Snapoleon.Snapoleon/logs/snapoleon.log`.

## Headless checks

None of these needs a privacy permission:

```sh
B=target/debug/snapoleon
$B --help && $B doctor
$B qr encode hi -o /tmp/q.png && $B qr decode /tmp/q.png --json
printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent","version":"0"}}}' \
  '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' | $B mcp
```

`$B capture --monitor 0 -o /tmp/s.png` needs Screen Recording for your terminal, or a running Snapoleon app that has
it (the capture then goes through the app; see [docs/CLI.md](docs/CLI.md#macos)).

## Rules

- Every user-visible string goes through `snap_core::t` / `tf`, with the key in `locales/en` and `locales/ru`
  (natural Russian) in the same change.
- Platform code sits behind `#[cfg(target_os = ...)]`; every public function compiles on Windows, macOS and Linux.
- No tokio in the client; blocking work runs on threads. Never block the UI thread.
- Comments explain why. No emojis anywhere.
