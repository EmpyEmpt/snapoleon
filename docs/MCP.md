# Observing a window with Snapoleon

[Connect the MCP server](CLI.md#mcp), then call `list_windows`. Check the app, title and PID. Window rows are fresh. The Screen Recording hint may be up to one second old. Use `permissions` to recheck it immediately.

On Windows, call `list_windows({"grouped":true})` to get `groups` alongside the usual rows.
Each group lists `window_ids` in front-to-back order for one `root_owner_id`. A hidden or filtered root
can be absent from the rows. Unknown owners produce singletons. Use a popup's own ID for its image.
See [menu ownership and scaling](CLI.md#windows-menus-dialogs-and-scaling) for monitor and window DPI.
Replace `3812` below with the intended window ID. Tool examples show the `arguments` object.

## Wait for a result in one call

Call **`watch_window`** to wait up to 30 seconds for PLAY to stay visible for 300 ms.

```json
{"window":3812,"wait_for":{"text":"PLAY","stable_ms":300},"timeout_ms":30000}
```

Snapoleon samples locally and returns metadata by default. In `structuredContent`, check
`watch.matched` and `watch.timed_out`. Use the final `capture_id` with `get_capture` to see the last
observation, even on timeout. Add `"output":"image"` to the watch to receive the preview in the same reply.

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
| `error` | OCR finds common English or Russian error words, or the supplied `text`. This is a heuristic. |
| `samples` | Collect `sample_count` samples, including the final one (2–9, default 3). |

For text, dialog and error conditions, `stable_ms` requires consecutive matching observations for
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

Accepted cancellation suppresses the reply. Native capture or OCR may finish before the worker exits.
Closing stdin or shutting down cancels outstanding watches. Standalone OCR has two separate worker
slots. A cold Vision model can take time to load. While it loads, other requests can still run. EOF
allows pending OCR to finish. Explicit cancellation suppresses the reply even when the OS is busy.

## Live frames and permissions

Ordinary `capture_window` requests take a fresh screenshot. On macOS 14 or newer, opt in to a silent,
cursor-free ScreenCaptureKit stream with `"live":true`. A `watch_window` request uses live sampling
when available by default. Set `"live":false` for individual screenshots.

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
1–128 masks must fit inside the source. Check the layout again if the window resizes.

`auto` uses local OCR to cover lines matching likely secrets and categories selected in Privacy
settings. It can miss text and does not detect faces or QR codes. Explicitly mask known private areas.
Pixel comparisons and OCR watches use the masked image. Avoid masking the text you want to detect.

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

To locate drawn text in a stored frame, call **`ocr_image`**.

```json
{"capture_id":"previous_capture_id","format":"words","query":"play"}
```

`query` matches a case-insensitive substring. Use `lines` for multiword labels. With `region`,
boxes still refer to the full input image. Apple Vision accepts `"literal":true` to skip language
correction for identifiers, and `"fast":true` for a model with fewer supported languages.
Use the default accurate mode for Cyrillic, punctuation and exact labels. A pixel check helps distinguish
isolated middle dots from bullets on flat, high-contrast backgrounds. For a native label, also check
`inspect_window` if an exact transcription matters.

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

### Example on a background Retina window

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
Fast OCR can lose punctuation or misread symbols. Accurate OCR still costs roughly as much as before.
The faster PNG encoder increased the static snapshot response from 64 to 148 kB on this panel.

A second panel changed a loading label to PLAY and checked a box. A single watch with a 140 ms
interval and a 300 ms stability requirement sampled 21 times over 2.94 seconds, ran OCR twice and
returned two cropped changes. The response was about 14 kB. Results depend on the target app,
display, permissions and host transport.
