#![allow(unsafe_code)]

use std::{slice, sync::mpsc, thread, time::Duration};
use windows::{
    Foundation::{Rect, TypedEventHandler},
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        Imaging::{BitmapPixelFormat, SoftwareBitmap},
    },
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::{
        Foundation::{E_FAIL, LPARAM, RECT, S_OK},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_WARP,
            Direct3D11::{
                D3D11_BOX, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIDevice,
            },
            Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
            RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
        },
        UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
    },
    core::{BOOL, Interface, Result, factory},
};

use super::contract::{OcrReader, OcrUnavailable, Region, TextLine};

const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

/// Captures the visible desktop on demand and recognizes text using Windows OCR.
///
/// Input and output are in physical virtual-desktop pixels (which may be negative
/// on secondary displays). Off-screen portions are ignored. Requires a usable
/// Windows Graphics Capture session and an installed OCR language from the user's
/// profile. A per-monitor crop larger than Windows OCR's limit is unavailable.
#[derive(Default)]
pub struct WindowsOcr;

impl OcrReader for WindowsOcr {
    fn read_region(
        &mut self,
        changed: Region,
    ) -> std::result::Result<Vec<TextLine>, OcrUnavailable> {
        if changed.width == 0 || changed.height == 0 {
            return Ok(Vec::new());
        }
        // WinRT work runs in its own MTA, even if the caller has a UI apartment.
        thread::Builder::new()
            .spawn(move || read_on_worker(changed))
            .map_err(|_| OcrUnavailable)?
            .join()
            .map_err(|_| OcrUnavailable)?
            .map_err(|_| OcrUnavailable)
    }
}

/// The text Windows OCR reads in an 8-bit grey image `width` by `height` pixels, one
/// line per row of text, or empty when there is none. Unavailable when Windows has no
/// OCR language for the user or the image is too large. Runs on this PC only.
pub fn read_gray(
    width: u32,
    height: u32,
    pixels: Vec<u8>,
) -> std::result::Result<String, OcrUnavailable> {
    if width == 0 || height == 0 {
        return Ok(String::new());
    }
    thread::Builder::new()
        .spawn(move || -> Result<String> {
            let _apartment = Apartment::init()?;
            let max = OcrEngine::MaxImageDimension()?;
            if width > max || height > max {
                return Err(E_FAIL.into());
            }
            let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
            let crop = Region {
                x: 0,
                y: 0,
                width,
                height,
            };
            let lines = recognize(&engine, crop, &pixels)?;
            Ok(lines
                .into_iter()
                .map(|line| line.text)
                .collect::<Vec<_>>()
                .join("\n"))
        })
        .map_err(|_| OcrUnavailable)?
        .join()
        .map_err(|_| OcrUnavailable)?
        .map_err(|_| OcrUnavailable)
}

struct Apartment;

impl Apartment {
    fn init() -> Result<Self> {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
        Ok(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { RoUninitialize() };
    }
}

fn read_on_worker(changed: Region) -> Result<Vec<TextLine>> {
    let _apartment = Apartment::init()?;
    let crops: Vec<_> = monitors()?
        .into_iter()
        .filter_map(|(monitor, bounds)| clip(changed, bounds).map(|crop| (monitor, bounds, crop)))
        .collect();
    if crops.is_empty() {
        return Ok(Vec::new());
    }
    if !GraphicsCaptureSession::IsSupported()? {
        return Err(E_FAIL.into());
    }
    let max = OcrEngine::MaxImageDimension()?;
    if crops
        .iter()
        .any(|(_, _, crop)| crop.width > max || crop.height > max)
    {
        return Err(E_FAIL.into());
    }
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let capture = CaptureDevice::new()?;
    let mut lines = Vec::new();
    for (monitor, bounds, crop) in crops {
        let pixels = capture.gray_crop(monitor, bounds, crop)?;
        lines.extend(recognize(&engine, crop, &pixels)?);
    }
    Ok(lines)
}

fn monitors() -> Result<Vec<(HMONITOR, RECT)>> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _dc: HDC,
        bounds: *mut RECT,
        state: LPARAM,
    ) -> BOOL {
        // EnumDisplayMonitors calls synchronously with a valid rectangle and our state pointer.
        let monitors = unsafe { &mut *(state.0 as *mut Vec<(HMONITOR, RECT)>) };
        monitors.push((monitor, unsafe { *bounds }));
        true.into()
    }

    let mut monitors = Vec::<(HMONITOR, RECT)>::new();
    let ok = unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        if previous.0.is_null() {
            return Err(windows::core::Error::from_thread());
        }
        let ok = EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut monitors as *mut _ as isize),
        );
        SetThreadDpiAwarenessContext(previous);
        ok
    };
    ok.ok()?;
    Ok(monitors)
}

fn clip(changed: Region, bounds: RECT) -> Option<Region> {
    let x = changed.x.max(bounds.left);
    let y = changed.y.max(bounds.top);
    let right = (i64::from(changed.x) + i64::from(changed.width)).min(i64::from(bounds.right));
    let bottom = (i64::from(changed.y) + i64::from(changed.height)).min(i64::from(bounds.bottom));
    (right > i64::from(x) && bottom > i64::from(y)).then(|| Region {
        x,
        y,
        width: (right - i64::from(x)) as u32,
        height: (bottom - i64::from(y)) as u32,
    })
}

struct CaptureDevice {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
}

impl CaptureDevice {
    fn new() -> Result<Self> {
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
        }
        let device = device.ok_or(E_FAIL)?;
        let context = context.ok_or(E_FAIL)?;
        let dxgi = device.cast::<IDXGIDevice>()?;
        let winrt_device = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        Ok(Self {
            device,
            context,
            winrt_device,
        })
    }

    fn gray_crop(&self, monitor: HMONITOR, bounds: RECT, crop: Region) -> Result<Vec<u8>> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor)? };
        let size = item.Size()?;
        if i64::from(size.Width) != i64::from(bounds.right) - i64::from(bounds.left)
            || i64::from(size.Height) != i64::from(bounds.bottom) - i64::from(bounds.top)
        {
            return Err(E_FAIL.into());
        }
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &self.winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            1,
            size,
        )?;
        let result = (|| {
            let session = pool.CreateCaptureSession(&item)?;
            // Cursor control is not available on all WGC versions.
            let _ = session.SetIsCursorCaptureEnabled(false);
            let result = (|| {
                let (send, ready) = mpsc::sync_channel(1);
                let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                    let _ = send.try_send(());
                    Ok(())
                }))?;
                let result = (|| {
                    session.StartCapture()?;
                    ready.recv_timeout(FRAME_TIMEOUT).map_err(|_| E_FAIL)?;
                    let frame = pool.TryGetNextFrame()?;
                    let result = self.read_crop(&frame, bounds, crop, size);
                    let _ = frame.Close();
                    result
                })();
                let _ = pool.RemoveFrameArrived(token);
                result
            })();
            let _ = session.Close();
            result
        })();
        let _ = pool.Close();
        result
    }

    fn read_crop(
        &self,
        frame: &Direct3D11CaptureFrame,
        bounds: RECT,
        crop: Region,
        size: windows::Graphics::SizeInt32,
    ) -> Result<Vec<u8>> {
        let content = frame.ContentSize()?;
        if content.Width != size.Width || content.Height != size.Height {
            return Err(E_FAIL.into());
        }
        let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
        let source: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let left = (i64::from(crop.x) - i64::from(bounds.left)) as u32;
        let top = (i64::from(crop.y) - i64::from(bounds.top)) as u32;
        let box_ = D3D11_BOX {
            left,
            top,
            front: 0,
            right: left + crop.width,
            bottom: top + crop.height,
            back: 1,
        };
        let desc = D3D11_TEXTURE2D_DESC {
            Width: crop.width,
            Height: crop.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        let mut staging = None;
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut staging))?
        };
        let staging = staging.ok_or(E_FAIL)?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        let width = crop.width as usize;
        let height = crop.height as usize;
        let mut pixels = Vec::with_capacity(width * height);
        unsafe {
            self.context
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &source, 0, Some(&box_));
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            // The staging texture has at least width * 4 bytes in every mapped row.
            for y in 0..height {
                let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                let bgra = slice::from_raw_parts(row, width * 4);
                pixels.extend(bgra.as_chunks::<4>().0.iter().map(|p| {
                    ((29 * u16::from(p[0]) + 150 * u16::from(p[1]) + 77 * u16::from(p[2])) >> 8)
                        as u8
                }));
            }
            self.context.Unmap(&staging, 0);
        }
        Ok(pixels)
    }
}

fn recognize(engine: &OcrEngine, crop: Region, pixels: &[u8]) -> Result<Vec<TextLine>> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(pixels)?;
    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Gray8,
        crop.width as i32,
        crop.height as i32,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let angle = match result.TextAngle() {
        Ok(angle) => angle.Value()?,
        // The bindings represent a null IReference as an error with a success HRESULT.
        Err(error) if error.code() == S_OK => 0.0,
        Err(error) => return Err(error),
    };
    let lines = result.Lines()?;
    let mut output = Vec::new();
    for index in 0..lines.Size()? {
        let line = lines.GetAt(index)?;
        let words = line.Words()?;
        let rectangles = (0..words.Size()?)
            .map(|n| words.GetAt(n)?.BoundingRect())
            .collect::<Result<Vec<_>>>()?;
        if let Some(region) = line_bounds(crop, &rectangles, angle) {
            output.push(TextLine {
                region,
                text: line.Text()?.to_string_lossy(),
            });
        }
    }
    Ok(output)
}

fn line_bounds(crop: Region, words: &[Rect], angle: f64) -> Option<Region> {
    let (sin, cos) = angle.to_radians().sin_cos();
    let (cx, cy) = (f64::from(crop.width) / 2.0, f64::from(crop.height) / 2.0);
    let (mut left, mut top, mut right, mut bottom) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for word in words {
        let (x, y) = (f64::from(word.X), f64::from(word.Y));
        for x in [x, x + f64::from(word.Width)] {
            for y in [y, y + f64::from(word.Height)] {
                // TextAngle rotates deskewed OCR coordinates clockwise back into image space.
                let (x, y) = if angle == 0.0 {
                    (x, y)
                } else {
                    let (dx, dy) = (x - cx, y - cy);
                    (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
                };
                left = left.min(x);
                top = top.min(y);
                right = right.max(x);
                bottom = bottom.max(y);
            }
        }
    }
    let left = (left.floor() as u32).min(crop.width);
    let top = (top.floor() as u32).min(crop.height);
    let right = (right.ceil() as u32).min(crop.width);
    let bottom = (bottom.ceil() as u32).min(crop.height);
    (right > left && bottom > top).then(|| Region {
        x: (i64::from(crop.x) + i64::from(left)) as i32,
        y: (i64::from(crop.y) + i64::from(top)) as i32,
        width: right - left,
        height: bottom - top,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clips_a_changed_region_to_each_display_in_desktop_coordinates() {
        let changed = Region {
            x: -120,
            y: 30,
            width: 260,
            height: 80,
        };
        let left = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let right = RECT {
            left: 0,
            top: 50,
            right: 1920,
            bottom: 1130,
        };
        assert_eq!(
            clip(changed, left),
            Some(Region {
                width: 120,
                ..changed
            }),
        );
        assert_eq!(
            clip(changed, right),
            Some(Region {
                x: 0,
                y: 50,
                width: 140,
                height: 60
            }),
        );
        assert_eq!(clip(changed, RECT { left: 140, ..right }), None);
        assert_eq!(
            clip(
                Region {
                    width: u32::MAX,
                    ..changed
                },
                left
            ),
            clip(changed, left),
        );
    }

    #[test]
    fn combines_word_boxes_and_translates_them_back_to_desktop() {
        let crop = Region {
            x: -120,
            y: 40,
            width: 100,
            height: 60,
        };
        let words = [
            Rect {
                X: 2.75,
                Y: 10.5,
                Width: 31.0,
                Height: 14.0,
            },
            Rect {
                X: 50.5,
                Y: 9.25,
                Width: 52.0,
                Height: 16.0,
            },
        ];
        assert_eq!(
            line_bounds(crop, &words, 0.0),
            Some(Region {
                x: -118,
                y: 49,
                width: 98,
                height: 17
            }),
        );
        assert_eq!(line_bounds(crop, &[], 0.0), None);
    }

    #[test]
    fn rotates_each_deskewed_word_box_clockwise_and_clamps_to_the_crop() {
        let crop = Region {
            x: -120,
            y: 40,
            width: 100,
            height: 80,
        };
        let words = [
            Rect {
                X: 62.0,
                Y: 45.0,
                Width: 12.0,
                Height: 12.0,
            },
            Rect {
                X: 92.0,
                Y: 18.0,
                Width: 7.0,
                Height: 26.0,
            },
        ];
        assert_eq!(
            line_bounds(crop, &words, 30.0),
            Some(Region {
                x: -69,
                y: 81,
                width: 49,
                height: 27,
            }),
        );
    }

    #[test]
    fn empty_region_does_not_require_capture() {
        assert_eq!(
            WindowsOcr.read_region(Region {
                x: 0,
                y: 0,
                width: 0,
                height: 100
            }),
            Ok(Vec::new()),
        );
    }

    #[test]
    #[ignore = "requires a visible interactive desktop with an OCR language installed"]
    fn captures_live_desktop_text_in_the_requested_region() {
        let region =
            std::env::var("HOWLPC_OCR_REGION").expect("set HOWLPC_OCR_REGION=x,y,width,height");
        let mut fields = region.split(',');
        let mut field = || {
            fields
                .next()
                .expect("missing region field")
                .parse::<i64>()
                .expect("invalid number")
        };
        let crop = Region {
            x: field().try_into().unwrap(),
            y: field().try_into().unwrap(),
            width: field().try_into().unwrap(),
            height: field().try_into().unwrap(),
        };
        let expected =
            std::env::var("HOWLPC_OCR_EXPECT").expect("set HOWLPC_OCR_EXPECT to the rendered text");
        let lines = WindowsOcr
            .read_region(crop)
            .expect("screen OCR unavailable");
        for line in &lines {
            println!("{} — {:?}", line.text, line.region);
        }
        assert!(lines.iter().any(|line| line.text.contains(&expected)));
        for line in lines {
            let bounds = RECT {
                left: crop.x,
                top: crop.y,
                right: (i64::from(crop.x) + i64::from(crop.width))
                    .try_into()
                    .unwrap(),
                bottom: (i64::from(crop.y) + i64::from(crop.height))
                    .try_into()
                    .unwrap(),
            };
            assert_eq!(clip(line.region, bounds), Some(line.region));
        }
    }
}
