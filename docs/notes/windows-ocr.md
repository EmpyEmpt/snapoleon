# Windows OCR quality

The Windows app keeps system OCR as the initial preference. Choose **Sokol OCR** for local Latin and Cyrillic text or **Sokol + Windows** for automatic reader selection. [Reader setup and commands](../SOKOL.md)

## What changed in 0.6.2

Some Windows Forms bitmaps contain almost-black fringes around small dark letters. The gap between two strokes can disappear. Both readers now estimate coverage from the original subpixels when the surrounding background stays uniform. They keep the original capture untouched. The same operation can hurt compressed text when video chroma bleeds into that background, so the correction requires several consistent strokes.

Windows.Media.Ocr sometimes returns a terminal prompt and its flags as separate lines. The Windows adapter considers their baseline, pitch and spacing before joining them. A larger read can also restore leading punctuation. Pure native mode cannot reconstruct a path or accent absent from the recognizer's results.

## Diagnostic comparison

One Windows x64 machine with English and Russian OCR packs, using the same four synthetic inputs for each reader. The embedded CPU reader used model step 311500 throughout.

| Expected text | Native before | Native 0.6.2 | Sokol before | Sokol 0.6.2 |
|---|---:|---:|---:|---:|
| Multilingual export panel, 16–25 px | 3/11 | 9/11 | 11/11 | 11/11 |
| Dark terminal, Consolas 18 px | 2/8 | 4/8 | 8/8 | 8/8 |
| 16 labels, Segoe UI 14 px, GDI+ DrawString | 8/16 | 9/16 | 16/16 | 16/16 |
| Same labels, WinForms TextRenderer | 0/16 | 9/16 | 6/16 | 15/16 |
| **Total** | **13/51** | **31/51** | **41/51** | **50/51** |

Before refers to the first Windows integration build. Each row counts expected nonempty strings recovered as single lines with exact case, punctuation, accents and internal spaces. Leading indentation, line order, extra detections and box positions are outside this count. The two label rows use the same text. These images guided development and cannot measure generalization.

The portable x64 build read “Otwórz” as “Otw6rz” with Sokol. Native OCR recovered both full PowerShell commands but still lost characters in a mixed-script file path. On a five-second video switching from the terminal to the export panel, search found and highlighted “Cancel” at 2 seconds on Windows and macOS.

## Evidence needed to change the default

1. Hold out real applications and fonts from development. Include 100%, 125%, 150% and 200% scaling, light and dark themes, DirectWrite, ClearType, GDI, small type, code punctuation, adjacent icons and mixed scripts. Preserve both lossless inputs and compressed recordings.
2. Compare native, Sokol and combined mode on identical captures with minimal and matching installed language packs. Evaluate the newer Windows AI reader separately on compatible hardware. Break down the misses by renderer, script and scale.
3. Require better exact command and label recovery and more correctly located targets without more false targets or worse uncached capture-to-MCP p95 latency. Track first use, resident reads, changed regions and unchanged frames separately. Measure these before tuning the combined reader's confidence threshold.
4. Prioritize training on observed glyph confusions and hard negatives. Profile CPU worker reuse, scratch buffers and batch padding before adding an accelerator. Extending the other eight Mac readers to Windows requires portable models and an independent quality comparison by script.
