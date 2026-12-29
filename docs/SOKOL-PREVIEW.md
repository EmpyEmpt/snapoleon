# Sokol private preview on Mac

Sokol reads text, estimates its position and identifies languages on this Mac. The reader
and its models run locally. Try a saved screenshot first. You can check the result without
granting screen access, opening the desktop app or changing your preferences.

The [private build](MACOS.md#private-sokol-build) requires macOS 14+ and shares the regular
app’s settings. Only one GUI instance runs at a time. Reconnect MCP after updates.

## Check your copy with a saved image

Unzip the preview. In Terminal, start in the folder containing the extracted
`Snapoleon.app` and replace `panel.png` with the path to your screenshot. A panel with
labels in two languages makes it easy to check both the text and the language tags.

```sh
APP="$PWD/Snapoleon.app"
SNAP="$APP/Contents/MacOS/snapoleon"
"$SNAP" doctor --json
"$SNAP" ocr panel.png --engine sokol --profile
```

In the doctor report, `exe` identifies this command and `app.exe` identifies a running desktop
copy if present. Look for `ocr.sokol_compiled: true` and count the codes in `ocr.sokol_languages`.

| [Mac package](MACOS.md#desktop-ocr-settings) | Recognition languages |
|---|---|
| Embedded model (16) | English, Russian, Spanish, French, German, Portuguese, Italian, Dutch, Turkish, Polish, Ukrainian, Vietnamese, Indonesian, Czech, Swedish, Romanian |
| Multilingual (24) | All 16 plus Chinese, Japanese, Korean, Arabic, Hindi, Bengali, Thai and Hebrew through local Core ML packs |

The `-world.zip` build includes the extra readers inside the app. Keep the bundle together.
If you see only 16 languages, check the selected app path and whether
`SNAPOLEON_SOKOL_PACKS` overrides the bundle. An empty override disables the packs.
Doctor reports configured coverage without loading the models. Read an image in a language
you need to check recognition. First use can take several seconds.

### Read the JSON

- `engine` is `sokol` or `sokol+local-packs` for this request. The latter means the extra
  readers are enabled. An English line can still use the embedded model. With
  `--engine sokol`, a blank result stays empty and a reader failure returns an error.
- `text` is the transcript. `language` describes the whole image or selected region.
  Inspect `lines` for each line’s `text`, `language`, `script`, `language_confidence`, `rect`
  and `words`. Language codes include `ja` for Japanese and `ar` for Arabic. Script codes
  include `Latn` for Latin and `Cyrl` for Cyrillic. A language of `mul` means mixed and
  `und` means undetermined. A page can have one dominant language and lines in others.
- Language confidence measures support for the tag. A word’s `confidence` concerns the
  recognized text. Neither guarantees correctness. Short labels, names, shared characters
  and numbers can be ambiguous. Nearby headings and columns can affect the language tag.
- `profile.ocr_ms` measures recognition in this call. `profile.model_step` and
  `profile.active_device` describe the embedded reader. You may see `cpu` even when Core ML
  handles other scripts. The build receipt is in `Contents/Resources/SokolBuild.json`.

### Read a line, code or a table

```sh
"$SNAP" ocr panel.png --engine sokol --region 24,60,320,36 --line --literal --json
"$SNAP" ocr editor.png --engine sokol --code
"$SNAP" ocr grid.png --engine sokol --tsv
```

Replace the example rectangle with `x,y,width,height` in original image pixels. Boxes keep
that origin. Use `--line` for one tightly cropped row and `--literal` to skip contextual
correction for identifiers. For mixed scripts, start with the regular page read. The
multilingual build also looks for rotated, stacked and curved labels on ordinary still
images. This extra pass is skipped for single-line, literal and incremental reads.
Use original-resolution images. Tiny type, icons and text over photos can produce missing
or spurious words.

`--code` estimates indentation and can remove a line-number gutter. Add `--json` to compare
the formatted text with the original lines. Use `--tsv` or `--markdown` on a visible grid
without `--line` or `--profile`. A table request exits with status 1 if no grid is found.

## Choose the local reader in the app

Select **Settings → Text and AI → Text recognition → Recognition engine → Sokol OCR**.
Hover over **Automatic detection** to see the languages. This selection keeps your previous
language preferences for other engines. Automatic redaction uses the regular recognizer.

The default **Automatic** tries Apple Vision first. **Sokol + Vision** and the
[CLI](CLI.md#choosing-an-ocr-engine) option `--engine auto` try Sokol if all preferred
languages are supported. Vision can handle uncertain, empty or failed reads. Treat
`provisional: true` as tentative. Use `--engine native` to request Vision directly.

## Find and select text on screen

| Task | Mac menu bar or default shortcut |
|---|---|
| Search all displays | **Find and select on screen** or `snapoleon://find_text` |
| Search an area | **Cmd+Shift+2**, draw a box, then **Cmd+F** or the magnifier. |
| Edit recognized text | **Cmd+Shift+2**, draw a box, then **T** for **Recognize text**. |
| Copy a whole region directly | **Copy text from screen** or **Option+Shift+Cmd+T**, then draw the box. |

[Find](APP.md#find-copy-and-translate) has no default global shortcut. Assign one in **Settings →
Hotkeys → Text and tools**. Reopen Find to refresh its frozen snapshot. Search within one line.
A precomposed `é` matches an `e` with a combining acute accent. Copy preserves the recognized
characters. **Enter** and **Shift+Enter** cycle through matches in the search field.

Click a word, double-click a line, drag through text or **Option-drag** a block. **Cmd+A**
selects all recognized text after scanning with an empty query.

Choose **Text**, **Code** or, for detected grids, **Table** (spreadsheet cells) or **Markdown**.
**Cmd+C** copies the preview and closes Find. Selected query text takes precedence. Word bounds,
indentation and columns are estimates. Review code before running it. Mixed-direction editing
has limited cursor support.

## Translate a changing area

Set **Settings → Text and AI → Translation service**. Supported targets depend on the provider.
Choose **Translate on screen** and draw inside one window, or **Option-drag** in Find and
choose **Translation**. The initial preview stays local.

- **Translate** sends selected text once to the provider, which may be remote.
- **Go live** opens a movable pin. It sends the first nonempty reading and changes from a fixed
  area. Pause or close it **before switching tabs or documents**. Pending requests can finish.
  Moving or resizing the source stops updates. Fast changes can be missed.

## Search and protect a recording

**Record region** uses **Option+Shift+Cmd+R**. Stop with **Option+Shift+Cmd+Period**.

- **Before recording**, choose categories in **Settings → Privacy** and enable **Settings →
  Recording → Mask private text while recording**. Vision covers detected lines in the recording
  only. Audio and input overlays are disabled. Detection can miss text.
  [Targeted CLI recordings](CLI.md#recording-and-live-privacy) cannot apply live masks.
- **After recording**, MP4 opens in the editor. Reopen with `"$SNAP" edit clip.mp4`.
  Press **Cmd+F**, choose **Scan text**, search a phrase and click a timestamp. Sokol samples
  the full source, including trimmed-out footage, up to once a second and 1,200 samples total.
  Brief text may be missed. The index lasts only for this editor session and can be partial
  if it reaches its 16 MiB limit.
- In [**Masks**](APP.md#recording-search-and-privacy), draw covers and **Set position here** at
  another time. Covers move linearly between positions. **Export silent copy** leaves the
  original intact. Review the copy before sharing.

## Read a file from an agent

For [MCP over stdio](CLI.md#connect-a-client), set the client’s command to the absolute path
of `Contents/MacOS/snapoleon` inside the preview and its argument to `mcp`. Here are tool
calls for the same session. Replace the path with a non-sensitive local image.

```text
profile({"prepare_ocr":"sokol"})
ocr_image({"path":"/path/panel.png","engine":"sokol","format":"lines","profile":true})
find({"path":"/path/panel.png","query":"Export","engine":"sokol","crop":true})
```

Preparation runs in the background. Check `profile({})` for the reader’s status. File calls
use pixels alone. The client receives the returned text and any requested crop.

## Observe a window from an agent

Call `permissions({})` and `list_windows({})`. Verify the app, PID and title.
Replace `3812` with its window ID and `FRAME` with the first `look` reply’s `capture_id`.

Use a non-sensitive window for this example. Metadata includes text. For private areas add
[privacy masks](MCP.md#mask-sensitive-areas) to **each fresh capture**, including the first.
For example, `"privacy":{"masks":[{"x":30,"y":50,"w":220,"h":40}]}` covers a rectangle in
window pixels. Adjust it to your source. Masked lookups skip Accessibility.

```text
look({"window":3812,"engine":"sokol"})
find({"capture_id":"FRAME","query":"Export","engine":"sokol","crop":true})
look({"window":3812,"since":"FRAME","changes_only":true,"engine":"sokol"})
watch_window({"window":3812,"engine":"sokol","wait_for":{"text":"Done","stable_ms":300},"timeout_ms":15000})
```

- [Look and find](MCP.md#read-a-window-then-locate-a-target) combine OCR and accessible
  controls without sending input. `find` reuses the saved frame here. Check `source`, `ambiguous`,
  `truncated` and `estimated` before trusting a location. `since` compares a fresh view to that frame.
- [Watch](MCP.md#choose-a-watch-condition) samples one window for up to 60 seconds. Check
  `watch.matched` and `watch.timed_out` even if a frame came back. After completion,
  `stop_watch({"id":3812})` releases the stream. To interrupt a running call,
  [cancel its request ID](MCP.md#cancel-an-active-watch).
- [Live streams](MCP.md#live-frames-and-permissions) require Screen Recording for the host.
  Native controls need Accessibility. Ordinary screenshots can use a permitted running app.
  A continuous Sokol watch can reuse unchanged lines and reread changed areas. Set
  `"profile":true` and inspect `profile.incremental` when present. A blink between samples
  can still go unseen.
