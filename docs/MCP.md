# Observing a window with Snapoleon

[Connect the MCP server](CLI.md#connect-a-client) and keep the same session for follow-up calls.
The [tool list](CLI.md#mcp) covers captures, text, controls and saved images. To observe one
background window without moving focus, start with a non-sensitive target.

| Tool | Arguments | What to check |
|---|---|---|
| `permissions` | `{}` | Check the host and running app separately. |
| `list_windows` | `{"query":"Editor"}` | Replace `Editor` with an app or title. Confirm the title and PID before using the ID. |
| `look` | `{"window":3812}` | Replace `3812` with that ID. Read the controls and text in `structuredContent.elements`. |
| `find` | `{"capture_id":"FRAME","query":"Export","crop":true}` | Use the `capture_id` from `look`. Check `count`, `ambiguous` and the matching crop. |

OCR runs locally. Your client receives the returned text and any requested images.
Apply [privacy masks](#mask-sensitive-areas) on the first observation and each fresh capture.
To start with a local file instead, pass `{"path":"/path/to/panel.png"}` to `look`. No screen
access is needed. Window rows are fresh, but their Screen Recording hint can be up to one second old.
Use `permissions` to recheck it immediately.

On Windows, call `list_windows({"grouped":true})` to get `groups` alongside the usual rows.
Each group lists `window_ids` in front-to-back order for one `root_owner_id`. A hidden or filtered root
can be absent from the rows. Unknown owners produce singletons. Use a popup's own ID for its image.
See [menu ownership and scaling](CLI.md#windows-menus-dialogs-and-scaling) for monitor and window DPI.

On X11, Snapoleon reads the modern window title first, then checks the older `WM_NAME` property
when the title is blank. Some X11 clients omit the process ID. If two windows have the same title,
use their distinct numeric IDs. Run `list_windows` again after a window closes.

Examples below show the tool's `arguments` object.

## Read a window, then locate a target

Call **`look`** with `{"window":3812}` for a single background observation. The default reply contains
no image. Each element has an `id`, `name`, `role`, `rect`, `center` and `source`. A native control
can also have `enabled`, `checked` or `selected`. Missing states are unknown.

| `source` | What Snapoleon observed |
|---|---|
| `ax` | An accessible control with bounds inside the requested area. |
| `ocr` | Drawn text. Its role is `text`. Appearance alone cannot establish that it is a button. |
| `ax+ocr` | A control with the same caption and overlapping visible text. |

Use **`find`** with the returned `capture_id` to search exactly those pixels and controls, even after
the window changes. A replay of a `look` or `find` capture inherits the original engine unless you
request another one. Repeat any nondefault recognition flags and file region for a cache hit.
Adding a privacy mask to a saved observation creates a separate image. It keeps the reader and
previous masks, then recognizes the newly masked pixels afresh.

For example, a heading and a disabled button might both say “Export package”.

```json
{"capture_id":"previous_capture_id","query":"export package","role":"button","enabled":false,"crop":true}
```

- Supply a window to `find` for a fresh observation, or a local `path` for OCR alone. Only frames
  from `look` and live `find` include a snapshot of accessible controls. Replaying a frame never
  requests controls from the current desktop. Check `accessibility` for `ok`, `not_recorded`,
  `permission_denied`, `unavailable`, `unsupported` or `masked`.
- `query` ignores case and repeated whitespace. Phrase bounds in `match_rects` cover whole words
  on one line. `estimated` marks inferred boxes. A single line can contain several occurrences.
  `count` counts elements. Each includes up to 32 phrase boxes. Check `matches_truncated` for more.
- Check `count`, `ambiguous` and `truncated`. The output `limit` (1–200, default 50) applies after
  matching. Setting it to 1 cannot resolve ambiguity. For a unique target, `crop` previews the
  matching text or the control. Missing or ambiguous targets return `crop:null` without an image.
  To select a specific result, supply its ID as `element` with the original `capture_id`.
- IDs are independent of filters and output limits. A change of state preserves the ID. Repeated
  labels carry `same_name_count`. Position distinguishes duplicates with the same role. After a relayout or label change,
  verify the bounds and name again. These references differ from `inspect_window`'s numbered labels.
- Rectangles use full-resolution window pixels when available, otherwise source pixels. Check
  `coordinate_space` and `area`. A live `region` limits the stored frame. A target crop limits only
  the preview. Use [privacy masks](#mask-sensitive-areas) for private data. A masked lookup skips
  accessibility completely because accessible names can repeat hidden text.

For a concise update, call **`look`** again with the same window, region and masks.

```json
{"window":3812,"since":"previous_capture_id","changes_only":true}
```

`changes` lists added, removed and updated IDs for the current filters. `elements` contains the
new and updated rows. Check `changes.partial` for incomplete or different accessibility coverage
or a provisional OCR reading on either frame. `changes.baseline_provisional` flags the earlier frame.
`delta` measures pixel changes in the stored area, including visual changes without labels.
To compare saved screenshots without reading the desktop, supply a local `path` to `look` for
each file. Pass the first `capture_id` as `since` on the second call. Compare complete files
without `region`. File comparisons use OCR and pixels alone.

## Wait for a result in one call

Call **`watch_window`** to wait up to 30 seconds for PLAY to stay visible for 300 ms.

```json
{"window":3812,"wait_for":{"text":"PLAY","stable_ms":300},"timeout_ms":30000}
```

Snapoleon samples locally and returns metadata by default. In `structuredContent`, check
`watch.matched` and `watch.timed_out`. Use the final `capture_id` with `get_capture` to see the last
observation, even on timeout. Add `"output":"image"` to the watch to receive the preview in the same reply.
For a supported label on Windows or macOS, see [choosing Sokol for a watch](#incremental-ocr).

To see what changed **now**, call **`capture_window`** with a previous capture ID from this session.

```json
{"window":3812,"since":"previous_capture_id","return":"changes"}
```

Use the same window, crop and masks for both observations. `since` and `return` are aliases for
`since_id` and `output`. For two existing frames use `diff_captures` with `before_id` and `after_id`.

- `"output":"changes"` returns measurements and up to `max_regions` previews from the newer image
  (1–8, default 4), largest changes first. Unchanged frames return no image. Check `delta.truncated`
  for omitted regions. Pixels lost on resize count toward the total but have no new image to crop.
- `"output":"metadata"` returns measurements alone.

### Leave the desktop alone

Use a window ID even if the window is covered. MCP leaves focus, pointer and desktop icons alone.
A minimized or suspended app may stop updating. If a target closes, list windows again.

Use a window-local `region` for a status bar. Desktop `capture_region` includes overlapping windows
and notifications. Menus and dialogs can have separate IDs. Check [ownership](CLI.md#windows-menus-dialogs-and-scaling)
before including them in `capture_windows`. The batch returns `captures` in the requested ID order.
Each window has its own capture time.

## Choose a watch condition

Use either `wait_for` as above or `condition` with its arguments at the top level.

| `condition` | What counts as a match |
|---|---|
| `text_appears`, `text_disappears` | OCR contains or lacks the `text` substring, ignoring case and whitespace differences. The first sample counts. |
| `changed` | Pixels differ from the first sample or a supplied `since_id`. |
| `stable` | The area stays quiet for `stable_ms` (default 500). An already idle window qualifies. |
| `settled` | A change occurs first, followed by quiet. Supply `since_id` if the change may have started before this call. |
| `dialog` | The window's accessibility provider reports a dialog (macOS and Windows). |
| `control` | A native control with the requested `role` or accessible name (`text`) and optional `enabled` state. Requires accessibility and an unmasked request. |
| `progress` | A visible percentage reaches `at_least`. With a `text` label, compare the first number following that label on the same line. |
| `error` | OCR finds common English or Russian error words, or the supplied `text`. This is a heuristic. |
| `new_error` | An additional matching OCR line appears compared with `since_id` or the first sample. Repeated messages count separately. Moving an unchanged line does not count. |
| `samples` | Collect `sample_count` samples, including the final one (2–9, default 3). |

For example, wait for the export button to become available.

```json
{"window":3812,"wait_for":{"role":"button","text":"Export package","enabled":true,"stable_ms":300}}
```

Or wait for the visible progress value to reach 90. Use 90 for 90 percent. A decimal point or
comma is accepted in the label's value. Crop to a single status line to avoid unrelated numbers.

```json
{"window":3812,"condition":"progress","text":"Progress","at_least":90}
```

For evaluated text, error, control and progress conditions, `watch.matches` reports up to 32
matches in **window pixels** including the offset of any region. Check `match_count`,
`matches_truncated` and `ambiguous`. A text match across line breaks can lack a single location.
`watch.observed_max` is the highest qualifying numeric reading in the last evaluated progress
sample, even below the requested threshold. A timeout can leave the last frame unevaluated.

For text, control, progress, dialog and error conditions, `stable_ms` requires consecutive matching observations for
50–60,000 ms. For pixel conditions, a channel difference greater than `threshold` (default 4 on a
0–255 scale) counts as a changed pixel. Nonzero thresholds ignore subpixel opacity shifts on translucent rounded outer corners. Set the threshold to zero for exact RGBA comparison. Raise `min_changed_pixels` from 1 to ignore small changes.

For example, use **`watch_window`** to see a status strip change and then settle.

```json
{"window":3812,"region":{"x":20,"y":80,"w":400,"h":60},"condition":"settled","recent_frames":2,"timeout_ms":10000}
```

- `interval_ms` sets the minimum time between sample starts (50–5,000 ms, default 200). Capture
  and OCR can take longer. Brief changes between samples can be missed.
- `timeout_ms` accepts 1–60,000 ms (default 5,000). Allow extra client time for in-flight work and delivery.
- A conditional watch keeps only the last observation by default. Changes mode also keeps its first reference frame. Request 0–8 earlier samples with
  `recent_frames`. For `samples`, use `sample_count` instead. Earlier frames share 96 MiB per watch.
  `watch.recent` lists earlier IDs and offsets (`at_ms`) from the start, oldest first. Check
  `watch.recent_truncated` for memory limits and `watch.samples` for the actual sample count.

### Cancel an active watch

Keep stdin open while waiting. Up to four watches can run concurrently. Match replies by JSON-RPC
request ID. To cancel request 42, send this notification with the original ID and type.

```json
{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":42}}
```

Accepted cancellation suppresses the reply. A native capture or OCR call can retain its worker
slot until it finishes. Closing stdin cancels outstanding watches and lets other pending OCR finish.

Two additional worker slots serve `ocr_image`, `look`, `find` and requests that read text or use
`privacy.auto`, including `capture_window` and `get_capture`. This lets other calls such as
`profile` run while Vision loads. If both slots are busy, wait for a request to finish before
submitting another OCR call.

## Live frames and permissions

Ordinary `capture_window` requests take a fresh screenshot. On macOS 14 or newer, opt in to a silent,
cursor-free ScreenCaptureKit stream with `"live":true`. A `watch_window` request uses live sampling
when available by default. Set `"live":false` for individual screenshots.

On Windows and Linux both tools use fresh snapshots. From 0.6.4, a cross-platform client can
send `"live":true` without changing the target or getting a macOS stream error. The response
reports `"source":"snapshot"`. There is no stream to close. On older versions omit `live`.

- Check `permissions` if capture fails. Streams require Screen Recording for the host running MCP.
  Ordinary screenshots can use the [running Mac app](CLI.md#macos). Reading accessible controls requires
  Accessibility for the host. On Windows, check [`server.interactive_session`](CLI.md#windows).
- Check `source` for `snapshot` or `sck_stream`. Within one stream, `stream.sequence` advances when
  the OS delivers a new frame. `stream.reused` indicates that Snapoleon reused a stream. An idle
  window can yield the same frame and ID across several watch samples.
- `stream.age_at_read_ms` measures frame age at readback. Top-level `age_ms` reflects the age when
  the server prepares the reply, including time spent waiting on an unchanged frame.
- A session keeps up to four streams. They expire after 10 seconds of inactivity. To release one
  sooner, call **`stop_watch`** with `{"id":3812}` after the watch ends. To interrupt a running request,
  [cancel it by JSON-RPC request ID](#cancel-an-active-watch).

## Crop and measure

A window's `region` uses full-resolution image pixels from the top left, before preview scaling.
It must fit inside the source. Capturing a crop retains only that crop under its ID. To zoom into
a stored frame without reading the desktop again, call **`get_capture`**.

```json
{"id":"previous_capture_id","region":{"x":20,"y":10,"w":200,"h":40}}
```

Both `get_capture` and `pin_capture` accept `capture_id` as an alias for `id`. Pass exactly one.

Here `(20,10)` is relative to the stored pixels. For a stored crop starting at `(20,80)` in a window,
the requested area starts at `(40,90)` in that window. Desktop `capture_region` coordinates can be negative.

Use `coordinates.preview_to_source` or the corresponding entry in `crops` for a change preview.
The two axes can round differently.

```text
source_x = offset_x + preview_x × scale_x
source_y = offset_y + preview_y × scale_y
```

Use `desktop_px`, `macos_points` or `windows_monitor_dip` where available. A display's `scale_factor`
describes its pixel density. `scale` is the preview width divided by the source width.

## Mask sensitive areas

Pass `privacy` on the **first** capture. For example, call **`capture_window`** with a known account
field masked and automatic detection enabled.

```json
{"window":3812,"privacy":{"masks":[{"x":30,"y":50,"w":220,"h":40}],"auto":true}}
```

Masks are opaque black rectangles in full-resolution source pixels **before** the crop. Each of the
1–128 masks must fit inside the source. If a masked watch stops because the window size or display
scale changed, check the positions before starting another watch. A layout change within the same
bounds can also move sensitive text outside a mask.

On a saved image, new masks use coordinates within that image. A replay cannot undo earlier
masks. To compare observations, keep the same mask rectangles and automatic scan order.

`privacy.auto` scans the full original image for likely secrets and categories selected in
Privacy settings. The scan uses the saved regular engine and languages, ignoring Sokol mode,
per-request overrides and line hints. A failed scan stops the request. A successful scan can still
miss text and does not detect faces or QR codes. Use explicit masks for known private areas.
Pixel comparisons, OCR watches and text output use the masked pixels. Avoid masking the target label.

On macOS, automatic masking with the regular Native or Auto engine needs Apple Vision.
Call `profile` with `{"prepare_ocr":"native"}` in advance, or let the first masked request
start preparation on a blank image. If Vision takes more than one second to prepare, the
request returns an error before capturing the screen. Check `profile({})` on the same connection.
When `ocr.vision` is `ready`, retry the original request with `privacy.auto` still enabled.

Each image has a five-second limit for waiting for the privacy worker and completing its
OCR scan. The server runs one such scan at a time. A timeout stops delivery and saving.
macOS may continue processing that one image. The server discards late results and starts
no other privacy scan until the worker is free. If timeouts persist, restart the MCP server.
These limits do not cover the capture itself, encoding or a separate text output request.

With `"profile":true`, compare `profile.privacy_prepare_ms` and `profile.privacy_scan_ms`
with `profile.grab_ms` on a successful capture. The scan time includes waiting for the worker.
A watch sums scan time over the frames it checked. These timings contain no recognized text.

Masking applies per request. Earlier files, captures and client messages remain intact. The macOS
app relay passes unmasked pixels through an owner-only temporary file. The app removes the file name
before writing any pixels. MCP applies masks before it stores a frame, saves it or sends results.

## Find a control or read text

On macOS and Windows, **`inspect_window`** reads accessible names, roles, states and window-local
bounds. Include `annotate` for a numbered preview.

```json
{"window":3812,"role":"button","query":"play","annotate":true}
```

If the button is `e1`, repeat the query with `"element":"e1"` to capture it. References depend on the
current layout and filters. Check `inspection.truncated`. Custom controls may have no accessibility entry.

## Read text with Sokol

On Windows or macOS, use `"engine":"sokol"` to require [Sokol OCR](SOKOL.md).
Windows builds from 0.6.2 support 16 embedded languages on CPU. The Mac app adds
eight languages with Core ML.

Use `"engine":"native"` for Windows.Media.Ocr or Apple Vision. With `"engine":"auto"`,
Sokol reads supported language selections first. System OCR can handle other languages,
failures, empty results and uncertain pages. Check `engine` in the reply.
A result of `sokol+local-packs` means the Mac script readers were enabled, even if the embedded
model could read the entire image.

Omit `engine` on a fresh observation to follow saved preferences. A fresh profile tries system
OCR first where available. On Linux, `auto` uses Tesseract and `native` is unavailable.
See [engine choices](CLI.md#choosing-an-ocr-engine).
The server refreshes saved OCR settings between requests. Reconnect after upgrading the binary.

To locate drawn text in a stored frame, call **`ocr_image`** with its `capture_id` or use `path`
for a local file.

```json
{
  "capture_id":"previous_capture_id",
  "region":{"x":20,"y":80,"w":400,"h":60},
  "engine":"sokol","format":"words","query":"play","profile":true
}
```

- `"format":"code"` estimates indentation for monospaced text and strips a detected gutter of
  sequential line numbers. Crop to the editor first. Inspect the text before execution.
  Use the same `capture_id` with `"format":"lines"` to recover the original readings.
- `query` matches a case-insensitive substring. Use `"format":"lines"` for multiword labels. Omit
  `query` for code and tables. An explicit engine or line mode returns `engine` and `text` for the text
  format, preserving empty reads. With no engine override, line mode, query or profile, text
  results keep the original plain text in `content`. When available, `structuredContent` adds
  the reader and language metadata alongside that text.
- OCR boxes use the original file or stored frame's full-resolution pixels. The example's
  `region` limits recognition but preserves the original origin. If you stored a window crop,
  add its `window_region` offset once to get window coordinates. Sokol estimates word boxes.
- Only `ocr_image` accepts `"literal":true` and `"fast":true`. Literal mode skips Sokol's spacing
  and script corrections or Vision's language correction. Fast mode selects Vision's smaller
  language set. Leave it off for Cyrillic or exact punctuation.
- `"line":true` treats the input as one tight line. It selects Sokol unless paired with
  `"engine":"auto"`. Omit it for native OCR, full pages and tables.

For text without a preview, set `"output":"text"` on `capture_window`, `capture_windows`,
`capture_screen`, `capture_region`, `get_capture` or `watch_window`. Each accepts `engine` and
`line` when reading text. Omit `since_id` on a text-only `capture_window` request.

### Language and provisional reads

When supplied by the reader, `language` describes the recognized page or requested region.
Sokol returns a language tag, `mul` for mixed languages or `und` for an undetermined language.
Other readers can report their configured language list. A query filters the returned rows
after recognition and leaves the page label unchanged.

Use `ocr_image` with `"format":"lines"` for individual labels. OCR rows in `look` and `find`
and OCR matches in `watch.matches` carry the same optional `language`, `script` (such as
`Latn` or `Cyrl`) and `language_confidence` fields. The latter measures evidence for the
line's language. `confidence` measures recognition quality. A phrase inherits the line label.

If `"provisional":true` appears, retry the same capture ID or file once `profile({})` shows
`ocr.vision` is `ready`. Stored pixels and previews remain available. Snapoleon skips caching
tentative OCR even on an unchanged stream. A text watch repeats recognition before deciding
whether text appeared or disappeared.
`watch.provisional_runs` counts skipped tentative readings, including an uncertain error baseline.
`watch.provisional` marks a final sample that still needs a definitive reading.

### Incremental OCR

For a single status line, call **`watch_window`** once. Adjust the window-local crop to fit the label.

```json
{
  "window":3812,"region":{"x":20,"y":80,"w":400,"h":60},
  "engine":"sokol","line":true,"wait_for":{"text":"Готово","stable_ms":300},
  "timeout_ms":15000,"output":"text","profile":true
}
```

Text and error watches can use `engine` and `line` even with the default metadata reply. Each
watch keeps its own OCR state for masked and cropped samples, including when `live` is false.
`watch.ocr_runs` counts actual recognition calls. `watch.ocr_reuses` counts identical samples
that skipped OCR. If the last sample was evaluated, `watch.engine` names its recognizer
and `watch.language` gives its page label when available.
A timeout can leave the final sample unevaluated. Always check `watch.matched`.

For repeated reads of a changing panel, call **`capture_window`** with a stable crop in the
[same live stream](#live-frames-and-permissions).

```json
{
  "window":3812,"live":true,"region":{"x":20,"y":80,"w":640,"h":360},
  "output":"text","engine":"sokol","profile":true
}
```

Sokol can reread affected areas and reuse unchanged lines. On an unmasked ScreenCaptureKit stream
it can discount widespread one-level RGB rounding noise for OCR. The profile keeps raw
`changed_pixels`, discounted `ignored_pixels` and `noise_only_frames` separate. Masked views,
privacy scans and visual diffs do not use this OCR optimization. Any change in single-line mode
rereads the whole line. For both watches and streams, incremental recognition applies to views up
to 9,437,184 pixels (4096 × 2304 by area). Larger views still support full OCR.

On an unmasked live stream the embedded reader can read a new ASCII counter value from exact
digit samples learned in that stream. Each digit must match pixel for pixel. Unfamiliar glyphs,
labels read as non-ASCII, unsupported language settings, external packs and literal requests
go back to the reader. A visually identical letter from another alphabet can still be misread.
`counter_frames` counts these changed values separately from identical frames and
rounding noise. A counter read can have zero model calls even when the displayed value changes.

Only the latest unmasked live capture can update the stream's OCR state. Keep the same view,
settings and options. The stream keeps one OCR reference and up to 256 KiB of digit pixels in
memory for up to 10 seconds of OCR inactivity.
Older IDs and masked live captures use independent reads unless a cached result is available.

### Prepare a local reader

Call **`profile`** early in a persistent session to request background preparation.
This call uses no screen pixels and leaves desktop preferences unchanged.

```json
{"prepare_ocr":"auto"}
```

Choose `sokol` to prepare the embedded reader. On Windows, `auto` prepares it only for
supported language preferences. Windows.Media.Ocr has no preparation step, so the Windows
schema offers `sokol` and `auto` only. Both `ocr.vision` and `ocr.sokol_packs` report
`unavailable`. On macOS, `native` prepares Vision and `auto` prepares Vision plus Sokol when
the language selection allows it. Call `profile` with `{}` on the same connection to check progress.

| Field | What `ready` means |
|---|---|
| `ocr.sokol` | The embedded reader can serve requests. It can start on CPU while acceleration prepares. |
| `ocr.sokol_packs` | Background preparation finished for the additional Core ML script readers. Check this separately for multilingual pages. |
| `ocr.vision` | Vision completed preparation. It may still need additional work for a different OS build or request. |

Each state can also be `cold`, `preparing`, `failed` or `unavailable`. The embedded reader's
device and model revision appear in `ocr.active_device` and `ocr.model_step`.

For a supported language, request `"engine":"sokol"` to require local Sokol output. Auto can
return a provisional reading during Vision startup. Automatic masking always performs its separate
regular-engine scan, which may take longer and, for the bundled OCRs engine, may download a
model on first use. No screenshot is included in that download.

### Read an OCR profile

| Field | What it measures |
|---|---|
| `profile.readback_skipped` | A live capture reused pixels. A fresh capture ID can still refer to the same `stream.sequence`. |
| `profile.cache_hit` or `profile.ocr_hit` | `ocr_image` or text delivery reused a recognition result. Changing only the query or format can reuse it. |
| `profile.active_device` | Sokol's embedded backend after the read. A switch can complete during recognition. Extra packs can use a separate backend. `model_step` identifies the embedded weights. A cache hit can omit it. |
| `profile.incremental` | Work for Sokol results. Check `full_frames`, `partial_frames`, `counter_frames`, `unchanged_frames`, `noise_only_frames`, `regions` and `reused_lines`. A watch aggregates these counts. |
| `profile.ocr_ms` | Recognition time. For a watch returning text, this includes both `watch_ocr_ms` and `delivery_ocr_ms`. |

For `ocr_image`, `source_ms` includes loading and any privacy scan. Compare it with `ocr_ms` and
the overall `total_ms`. Within `incremental`, compare `read_pixels` with `source_pixels`. The reader
can include context around `changed_pixels` or retry a frame. Counts exclude exact cache hits and frames
answered by Vision. For end-to-end timing include [delivery](#measure-processing-and-delivery-separately).

## Keep a baseline

Session captures stay in memory, separate from the desktop library. The server keeps up to 16 recent
unpinned frames plus active pins, with a limit of 80 total and a 256 MiB budget including cached
previews and OCR. Large frames can evict older ones sooner.

Set `pin_seconds` on capture or call **`pin_capture`** with an existing session ID.

```json
{"id":"previous_capture_id","ttl_seconds":120}
```

Pins last 1–3,600 seconds (default 600 for `pin_capture`). Pass `"pin":false` to release one.
Expiration or release restores the original eviction order. An old frame can disappear immediately.
If a batch cannot fit, release unused pins or capture individual crops. Disconnecting ends all pins.

## Measure processing and delivery separately

Include `"profile":true` on the call you want to measure. Compare the same window, region, output
mode and preview size. Timings such as `grab_ms`, `ocr_ms`, `resize_ms` and `encode_ms` cover individual
stages. `delivery_prep_ms` includes output preparation, so adding every field would double-count work.

Then call **`profile`** with `{}` on the same connection. Check `previous.request_id` because another
watch may have replied in between. `encoded_bytes` includes the JSON-RPC reply and newline.
`serialize_ms` measures JSON serialization and `write_ms` covers writing and flushing stdout.
Measure end-to-end latency at the client through receipt and decoding.

### Historical baseline for 0.3.1 and 0.4.0

Both public versions predate Sokol. The OCR rows below measure Vision and the capture cache.
These are local measurements on one Apple Silicon Mac running macOS 27.2.1. A client timed stdio
requests through Codex app-server 0.180.0, from sending the request until receiving the complete
response line. Both versions used the same 1340 × 764 AppKit panel and full-size PNG previews.
Values are warm medians of nine calls for capture and enumeration, seven for OCR.

| Operation | 0.3.1 | 0.4.0 |
|---|---:|---:|
| List windows | 10.96 ms | 0.45 ms |
| Capture a static window once per call | 120.54 ms | 49.51 ms |
| Read the same window with a running stream | — | 15.12 ms |
| Read a changing window with a running stream | — | 14.85 ms |
| Retrieve a stored preview | 11.70 ms | 0.85 ms |
| Repeat OCR on the same capture ID | 82.95 ms | 0.16 ms |
| Read the same PNG from disk, accurate OCR | 85.81 ms | 94.47 ms |
| Read the same PNG from disk, fast OCR | — | 22.91 ms |

The first stream read took 91–105 ms. Subsequent reads return the latest available surface and
can repeat a sequence number. The changing window produced eight distinct sequences in nine reads.
Vision Fast could lose punctuation or misread symbols on this panel.
The faster PNG encoder increased the static snapshot response from 64 to 148 kB on this panel.

A second panel changed a loading label to PLAY and checked a box. A single watch with a 140 ms
interval and a 300 ms stability requirement sampled 21 times over 2.94 seconds, ran OCR twice and
returned two cropped changes. The response was about 14 kB. Results depend on the target app,
display, permissions and host transport.
