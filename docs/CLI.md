# Command line interface

Run `snapoleon --help` and `snapoleon <command> --help` for the authoritative option list (the text follows the
app language).

`snapoleon` with no arguments starts the tray app. A request to open a view, such as
`snapoleon capture` without an output target, goes to the running GUI over local IPC if available.
File OCR, QR decoding, list commands and the MCP server run in the invoked process even
when the GUI is open. An existing MCP server keeps its own loaded binary until restarted.

A bare first argument is understood without a subcommand, which is how desktop entries (`snapoleon %U`), file
associations and drag-and-drop call the app: `snapoleon snapoleon://capture_region` is `snapoleon url ...`, and
`snapoleon shot.png` (any existing path) is `snapoleon edit shot.png`.

## Read a window in the background

Use `list windows` to identify the app, title and process. Replace `4182` with its current window ID.
In a shell with binary pipes, send the PNG straight to OCR.

```sh
snapoleon doctor --json
snapoleon list windows --json
snapoleon capture --window-id 4182 --format png --out - | snapoleon ocr - --engine auto --json
```

This skips the selection overlay, clipboard, file save and Library. Treat the returned text as
private. To keep a file and return its geometry, run
`snapoleon capture --window-id 4182 --out panel.png --json`.
For repeated reads or [masking before a frame reaches an agent](MCP.md#mask-sensitive-areas),
[connect an MCP client](#connect-a-client) and reuse the capture ID.

Window capture depends on the desktop session. Check [macOS permissions](#macos) or the
[Windows session](#windows). Linux window enumeration depends on the window manager and can
be limited under Wayland. If the target is missing, avoid capturing unrelated windows.
Reading an existing PNG with `snapoleon ocr panel.png --json` needs no screen access.

## Windows

If `snapoleon` is missing from PATH, check the installed copy first. A checkout's `target\release` can still
contain a much older executable even after pulling the latest source.

```powershell
$snap = "$env:LOCALAPPDATA\Programs\Snapoleon\snapoleon.exe"
& $snap --version
& $snap doctor --json
& $snap list windows --json
```

The per-user installer adds its folder to your user PATH. Restart the terminal or agent host to pick up the change.
Use `& $snap install-cli` to repair the entry or `& $snap install-cli --remove` to undo it. These commands leave
pre-existing PATH entries alone. Compare `doctor`'s `exe` and `on_path` if another copy runs first.
The MSI installs under `$env:ProgramFiles\Snapoleon` and registers the machine PATH. Portable copies leave PATH alone.

An SSH shell or Windows service can list a virtual monitor without being able to capture it. Check
`permissions.interactive_session` in `doctor --json` or `server.interactive_session` in MCP `permissions`.
When it is false, launch the CLI or MCP server inside the signed-in desktop session. OCR and QR decoding of
existing files still work over SSH. A true value identifies the interactive window station, even if the desktop is locked.

Use `snapoleon.exe` in PowerShell, cmd and MCP configurations. It is a console program, so PowerShell waits
for it and sets `$LASTEXITCODE`. Desktop shortcuts use `snapoleon-gui.exe` to launch without a console.

## Commands

| Command | Purpose |
|---|---|
| `snapoleon capture` | Capture a region, window, monitor or full screen; optionally run a pipeline and print or copy the result. |
| `snapoleon record` | Open the recorder or [record a specific target](#recording-and-live-privacy). |
| `snapoleon ocr <image>` | [Read text](#choosing-an-ocr-engine) from an image or stdin. |
| `snapoleon qr decode <image>` / `qr encode <text>` | Decode QR codes and barcodes, or draw a QR code. |
| `snapoleon upload <file>` | Upload a file to a configured destination and print the link. |
| `snapoleon pin <image>` | Show an image as an always-on-top pin. |
| `snapoleon edit <image>` | Open an image or `.snap` project in the editor. |
| `snapoleon history search [words]` | Search the capture library. |
| `snapoleon pipeline list` / `pipeline run <id> <image>` | List and run configured pipelines. |
| `snapoleon list monitors` / `list windows` | Show the monitor indexes, window ids and rectangles the capture options take. |
| `snapoleon doctor` (alias `permissions`) | Check the installation: version, paths, signature, the running app, privacy permissions. |
| `snapoleon install-cli` | Register this installation on PATH. Windows offers `--remove`. macOS and Linux accept `--dir DIR`. |
| `snapoleon mcp` | Run the MCP server on stdio. |
| `snapoleon settings` | Open the Settings window. |
| `snapoleon quit` | Quit the running app (does nothing when it is not running). |
| `snapoleon url <snapoleon://...>` | Handle a `snapoleon://` URL (used by the OS URL scheme registration). |

## Recording and live privacy

Run `snapoleon record` without arguments to choose the area in the app and use its
[live masking settings](APP.md#mask-private-text-during-recording).

With `--region`, `--window` or `--monitor`, the CLI records directly and cannot apply live masks.
If **Mask private text while recording** is enabled, the command exits with code 2 before
requesting screen access. To deliberately make one unmasked recording, add `--allow-unmasked`
with a target. Saved audio and input overlay preferences apply where supported. The flag
leaves settings unchanged and recording policy still applies. With live masking off,
targeted commands work without this flag. See `snapoleon record --help` for options.

## Choosing an OCR engine

The Windows app (0.6.2 or later) and Mac app include [Sokol OCR](SOKOL.md).
Check `ocr.sokol_compiled` and
`ocr.sokol_languages` in `snapoleon doctor --json` for the installed build and its configured
languages. This check skips model loading. Read `engine` in the OCR result to verify a particular call.

```sh
snapoleon ocr panel.png --engine sokol --json
snapoleon ocr panel.png --region 24,60,320,36 --line --literal --json
snapoleon ocr panel.png --engine native --json
snapoleon ocr panel.png --engine auto --profile
snapoleon ocr editor.png --engine sokol --code
snapoleon ocr - --line --profile < status-line.png
```

| Request | Behavior |
|---|---|
| Omit `--engine` | Use the saved **Recognition engine**. A fresh profile uses **Automatic**, which tries system OCR where available, then Tesseract and finally OCRs on failure. |
| `--engine sokol` | Require the local Sokol reader regardless of the language list. A blank read stays empty. An unavailable or failed engine returns an error. |
| `--engine native` | Require system OCR, Apple Vision on macOS or Windows.Media.Ocr on Windows. Linux has no native backend. |
| `--engine auto` | Try Sokol for covered language preferences on Windows and macOS. System OCR handles unsupported languages, failures, empty reads and uncertain pages. On Linux, use local Tesseract. |

The override lasts for one request. `--engine auto` corresponds to **Sokol + Windows** or
**Sokol + Vision**. Snapoleon checks all selected languages, using the OS language preferences
when the list is empty. On Windows, Auto can keep Sokol text if Windows OCR fails or finds
nothing. It can also try Sokol if Windows has no usable reader for the requested languages.
On builds without Sokol, explicit `sokol` requests fail. Auto uses the system engine on Windows
and macOS or Tesseract on Linux. Only the saved **Automatic** chain can download OCRs models
on first use. Recognition runs locally.

Read `engine` to distinguish `sokol`, `sokol+local-packs`, `windows` and `vision`. Sokol reports the
detected page `language`, including `mul` for mixed text and `und` where evidence is weak.
Each line can include `language`, `script` and `language_confidence`. In Auto mode, a nonempty
uncertain result can have `provisional: true` while Vision is cold. For a definitive native
read, use `--engine native`. Explicit Sokol recognition uses only Sokol.

Use `--region x,y,w,h` for one rectangle inside the source image. Both line and word boxes keep the original image origin.
Use `--literal` to skip Sokol contextual corrections and inline splitting or Vision language correction.
Use `--line` only when the image or region contains a single line. It skips page detection and
selects Sokol even if the desktop uses another engine. Pair it with `--engine auto` to allow a
fallback. It conflicts with `--engine native`. For `--markdown` or `--tsv` tables, omit
`--line`, `--code`, `--json` and `--profile`. Word boxes from Sokol are estimates in original image pixels.

Use `--code` for screenshots of monospaced source. Crop to the editor when possible. This
format estimates indentation, preserves vertical gaps and removes a detected gutter of
consecutive line numbers. `--code --json` keeps the original unformatted lines and boxes
alongside the formatted `text`. In Sokol code mode the formatter can also compare
the height of a member name’s first letter with nearby lowercase glyphs in the
same monospaced identifier. This can change the case in formatted text.
`--literal` disables the glyph comparison and reader corrections.
Review the result before executing any code or command.

`--profile` implies JSON. Inside `profile`, `source_ms` covers reading and decoding the image.
`ocr_ms` includes recognition and any first-use model setup. `total_ms` covers both and result
preparation, excluding process startup and stdout delivery. For Sokol, `active_device` reports
the embedded reader's backend after the read. It can change during warmup, and local packs
can run separately. `model_step` identifies the embedded weights. Each CLI invocation starts a new process. Use [MCP](MCP.md#incremental-ocr) for
repeated observations with a shared model and incremental recognition.

### OCR in redaction pipelines

Put **AutoRedact before Save, Upload, Copy or Notify** when the original must stay private.
AutoRedact uses the saved regular recognizer, even when Sokol is selected for reading.
Recognition can miss sensitive content. Review pixels before sharing.

After a mask is applied, Snapoleon discards earlier transcripts, translations, codes, file
references and links from the result. A pending editable document is flattened onto its
masked image. A subsequent Save or Upload attaches the new output. A failed scan cancels
history insertion. If the scan finds no matches, existing outputs remain available.
Files, uploaded copies, notifications and clipboard actions already produced earlier in
the pipeline cannot be recalled by a later mask.

## Coordinates

Capture inputs and screen rectangles are in **physical pixels** of the virtual desktop, with the origin at the top-left of the
primary monitor; monitors to its left or above have negative coordinates. `snapoleon list monitors` prints each
monitor's rectangle and scale factor. On macOS, convert offsets relative to the relevant monitor using its scale, then add its origin in points.
For MCP captures, use `coordinates.macos_points` and the per-display mapping when available. A window
can span displays with different backing scales.

```sh
snapoleon list monitors                    # 0  Built-in Retina Display  0,0,3024,1964  2x  primary
snapoleon list windows                     # 4182  Safari  Snapoleon - GitHub  0,74,3024,1890
snapoleon capture --region 0,0,1200,800 --out part.png
snapoleon capture --window Safari --out page.png    # title or app name, case-insensitive
snapoleon capture --window-id 4182 --out page.png --json
```

Headless title lookup checks exact title and app-name matches before substrings. If several windows match
or a target closes, run `list windows` or MCP `list_windows` again to choose a current ID. A CLI capture can
include a shadow, so use `screen_rect` for the image origin and the `window` object for the visible frame.

### Windows menus, dialogs and scaling

Window capture uses Windows.Graphics.Capture (Windows 10 version 1903 or later). It captures the selected window
even if another window covers it, provided the app continues to render. It never substitutes a desktop crop.
Menus and owned dialogs can be separate windows. Choose their ID to capture them individually. To include
everything visible over the parent, use a region capture. That includes any unrelated windows covering that region.

`list windows --json`, MCP `list_windows` and a window capture's `window` share these fields when available.

| Field | Meaning |
|---|---|
| `class_name`, `owner_id`, `parent_id`, `root_owner_id` | Win32 class and relationships. Group by root owner. A popup's parent can be its owner. Missing relationships are null. |
| `owner_window_id` | Top-level window containing the owner. A native menu may report a child control as its raw `owner_id`. |
| `physical_rect` | Visible frame in desktop pixels, with `x`, `y`, `w`, `h`. |
| `monitor_origin`, `monitor_dpi`, `scale_factor` | Desktop pixel origin of the display containing most of the window, its effective DPI and physical pixels per device-independent pixel (DIP). |
| `logical_rect` | Frame in DIPs relative to that monitor's origin. |
| `window_dpi`, `window_scale_factor` | DPI as seen by the target application and its ratio to 96 DPI. A DPI-unaware process can report 96 on a scaled display. |

For each axis, `desktop_px = monitor_origin + logical_coordinate × scale_factor`. At 125% scaling a 100-DIP
offset is 125 physical pixels. For a window-local offset, start at `physical_rect` instead. MCP's top-level
`scale` is the preview resize ratio. An input driver may require its own binding to the child window.
Minimized rows expose restore geometry only. Restore the window and refresh the list before using its position.

## Output and exit codes

Results go to standard output, progress and diagnostics to standard error, so a script can capture one without the
other. Errors are one line starting with `Error:` on standard error.

| Exit code | Meaning |
|---|---|
| 0 | Success. |
| 1 | The command failed (nothing to capture, no permission, upload error, no code found, ...). |
| 2 | Bad arguments (unknown option, malformed region, no target given). |

Without `--json` a command prints the most useful single thing: the link if there is one, else the saved file, else
the text. These take `--json` for the full result:

| Command | JSON |
|---|---|
| `capture ... --json` | `id`, `file`, `url`, `short_url`, `delete_url`, `text`, `codes`, `width`, `height`, `screen_rect`, `window` when available |
| `ocr <image> --json` | `text`, `engine`, `language`, `lines` with words and boxes in image pixels, optional `profile` |
| `qr decode <image> --json` | `format`, `text` and the box of each code |
| `history search --json` | the library entries |
| `pipeline list --json` / `pipeline run ... --json` | the pipelines / the outcome, as for `capture` |
| `list monitors --json` / `list windows --json` | the same objects as the MCP `list_monitors` / `list_windows` |
| `doctor --json` | `version`, `os`, `os_version`, `arch`, `exe`, `portable`, `bundle`, `signature`, `host_app`, `on_path`, `paths`, `permissions`, `app`, `ocr.sokol_compiled`, `ocr.model_step`, `ocr.sokol_languages` |

Named capture pipelines run in the desktop app. The CLI rejects combining `--pipeline` with headless output
options (`--json`, `--out`, `--format`, `--copy`) or `--cursor` and `--delay`.

`--out -` writes the image to standard output (`capture`, `qr encode`), and `ocr -` / `qr decode -` read the image
from standard input.

## macOS

**Putting `snapoleon` on PATH.** Run `/Applications/Snapoleon.app/Contents/MacOS/snapoleon install-cli`, or use
Settings > Advanced > Command line tool. It writes `/usr/local/bin/snapoleon` (asking for an administrator password
when that folder needs one; `--dir ~/.local/bin` avoids that), a two-line script that `exec`s the binary inside the
app. Do not symlink the executable instead: macOS identifies an app by the path it was started from, and a symlinked
binary runs without its bundle (no bundle id, no Info.plist, privacy grants that never apply). The Homebrew cask
installs the same kind of script.

**Privacy permissions.** macOS checks Screen Recording, Accessibility and the rest against the app that *started* a
process. A headless command run from Terminal, iTerm, an editor or an agent host (Claude, Codex) is therefore checked
as that app, not as Snapoleon, and Snapoleon's own grant does not apply to it. Snapoleon handles this for you:

- A CLI capture with a target can ask the running Snapoleon app to take the screenshot through a temporary
  file. If the app is closed, a command launched from inside `Snapoleon.app` (directly or through the PATH
  script) can start it in the background. Only the app then needs Screen Recording.
- Ordinary MCP screenshots can use that grant through a compatible Snapoleon app **already running**
  on the Mac. MCP never launches the app. For [live streams](MCP.md#live-frames-and-permissions)
  the host itself needs Screen Recording.
- If the relay is unavailable (for example a bare build with no app running), the error names the app that needs the
  permission, for example `Terminal`.
- `record` with a target cannot be handed over, so it needs Screen Recording for the app that started it.
- A GUI start from a terminal (`snapoleon`, `snapoleon capture` without a target, `snapoleon capture --pipeline ...`)
  relaunches the app through LaunchServices and forwards the request, so the app runs under its own identity and its
  answer still prints in the terminal.
- `list windows` without Screen Recording shows empty titles (macOS hides them); it says so on standard error.
  `capture --window <title>` still works, because the app matches the title itself.

`snapoleon doctor` shows the permissions of both: this process and the running app. Each permissions object has
`screen_recording`, `accessibility`, `input_monitoring`, `microphone` and `needs_relaunch`. `needs_relaunch` is true
when the app sent the user to grant Screen Recording (its prompt or its System Settings page) and still cannot use it:
macOS applies a grant only to processes started after it, so restart the app (`snapoleon quit`, then open it) and
check again. macOS does not expose a pending grant, so it is also true when the switch was left off; after a restart
it is false until the app asks again.

## URL scheme

A `snapoleon://` link can be fired by any web page, so it is untrusted and deliberately weak. The link names an action
by its key (`snapoleon://capture_region`, `capture_window`, `record_region`, `ocr_region`, ...), and the app starts
that action the way its hotkey would, with the default pipeline: the overlay or picker opens and the user chooses the
target. Everything after `?` is ignored, so a link cannot carry a region, window, monitor, pipeline or file path.

- `capture_monitor`, `capture_all_monitors` and `capture_last_region` open the region overlay, and `record_screen`
  opens the region recorder, because a link must not capture or record the screen on its own.
- `step_capture_toggle` is refused.
- `snapoleon://find_text` opens [Find](APP.md#find-copy-and-translate) and starts local OCR on a frozen
  snapshot of the displays. The link cannot supply a query, copy the result or start translation.
- `snapoleon://library` and `snapoleon://settings` open those windows.
- There are no `edit` or `pin` links. To open or pin a file use `snapoleon edit <path>` / `snapoleon pin <path>`
  (file associations do this), and for a non-interactive capture with a region, window, monitor or pipeline use
  `snapoleon capture`; both come from your own command line, not from a link.

## MCP

`snapoleon mcp` speaks the Model Context Protocol (JSON-RPC 2.0, one message per line) on stdio, protocol versions
2025-06-18, 2025-03-26 and 2024-11-05. Call `tools/list` for the installed server's argument schemas.

See **[Observing a window](MCP.md)** for one-call waits, changed areas, crop coordinates, masking, frame
retention and cancellation. The tools observe the desktop without sending clicks or keystrokes.

| Tool | Use |
|---|---|
| `permissions` | Check the server and running app separately. See [macOS](#macos) and [Windows](#windows). |
| `list_monitors`, `list_windows` | Get display geometry or window IDs in front-to-back order. Filter windows by `query` or `pid`. |
| `look`, `find` | [Read controls and drawn text](MCP.md#read-a-window-then-locate-a-target) or locate a match by `query`, `role` or `element` in a window, file or stored frame. |
| `capture_screen`, `capture_region` | Capture one `monitor` (primary by default) or a desktop rectangle with `x`, `y`, `w`, `h`. |
| `capture_window` | Select a window by `window` or `id`, or match a `title`. Use `region` for a local crop or `since_id` for changes. |
| `capture_windows` | Supply `ids` for up to six distinct windows in one call. |
| `watch_window` | Wait for a condition or collect samples within a time limit. |
| `stop_watch` | Release a live window stream by window `id`. |
| `inspect_window` | Find accessible controls by `role` or `query` on macOS and Windows. |
| `get_capture`, `pin_capture` | Retrieve a session or library image by `id`, or protect a session capture from eviction. |
| `diff_captures` | Compare `before_id` and `after_id` without taking another screenshot. |
| `ocr_image` | Read a `path` or `capture_id` as `text`, `code`, `markdown_table`, `tsv`, `lines` or `words`. |
| `decode_codes` | Read QR codes and barcodes from a `path` or `capture_id`. |
| `search_history` | Search the library by `query` with `limit` from 1 to 50 (default 10). |
| `profile` | Inspect the previous reply's serialized size and delivery times. On Windows and macOS, [prepare OCR](MCP.md#prepare-a-local-reader) and check model readiness. |

For a screenshot, choose `output` of `image`, `metadata` or `text` (OCR). PNG previews default to a
maximum long side of 1568 px. Set `max_side` from 64 to 4096 to change that limit. Use `save_to`
with a new absolute path for a full-resolution PNG, JPEG or WebP file. It never replaces an existing
file. With `save_to` the default output is metadata. Request `"output":"image"` for a preview as well.

### Connect a client

On macOS, choose the command for your client.

```sh
codex mcp add snapoleon -- /Applications/Snapoleon.app/Contents/MacOS/snapoleon mcp
```

```sh
claude mcp add snapoleon -- /Applications/Snapoleon.app/Contents/MacOS/snapoleon mcp
```

Claude Desktop and other clients (`claude_desktop_config.json`):

```json
{
  "mcpServers": {
    "snapoleon": { "command": "/Applications/Snapoleon.app/Contents/MacOS/snapoleon", "args": ["mcp"] }
  }
}
```

For Claude Code on Windows with the per-user installer, use the absolute path so the agent can start immediately.

```powershell
claude mcp add snapoleon -- "$env:LOCALAPPDATA\Programs\Snapoleon\snapoleon.exe" mcp
```

For JSON configurations use the actual path with escaped backslashes. Settings > Advanced shows ready-to-copy
CLI and MCP snippets. On Linux use the full executable path or `snapoleon` if the host can find it on PATH.
