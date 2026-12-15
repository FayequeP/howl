# Windows OCR adapter

This is an adapter only. Nothing in Zipline detects a changed region or falls
back to OCR by itself: the only caller is the manual `zipline ocr <x> <y> <w> <h>`
subcommand. The live test below is `#[ignore]` and runs in no CI job.

On Windows, instantiate `WindowsOcr` and call `OcrReader::read_region` with
the rectangle to read. Supply a rectangle in physical
virtual-desktop pixels; text line rectangles use the same coordinates. Empty
or entirely off-screen regions return no lines. Regions across monitors are
clipped to each monitor and read separately.

Windows Graphics Capture supplies one frame per intersecting monitor. The
adapter copies only the requested rectangle before OCR and uses D3D11 WARP
(software rendering), so no dedicated GPU or external OCR service is required.
It does not capture between calls or save screen content. Windows may show its
capture indicator while a frame is in use.

Capture needs an interactive desktop that supports Windows Graphics Capture.
OCR needs an installed Windows OCR language matching the user's language
profile. Capture or recognition failures, including a per-monitor crop that
exceeds the OS OCR image size limit, return `OcrUnavailable`.

## Interactive smoke test

Display large, high-contrast text (e.g. **Read this screen**) and identify a
physical-pixel rectangle containing it. With the text visible and unobscured,
run this in PowerShell:

```powershell
$env:ZIPLINE_OCR_REGION = '100,100,500,150' # Replace with the actual x,y,width,height.
$env:ZIPLINE_OCR_EXPECT = 'Read this screen'
cargo test --locked captures_live_desktop_text_in_the_requested_region -- --ignored --nocapture
```
