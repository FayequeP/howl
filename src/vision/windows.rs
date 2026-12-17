//! Window captures on Windows: one window's client area through `PrintWindow`, which
//! draws that window alone, even behind others, and never the rest of the desktop.
#![allow(unsafe_code)]

use super::Frame;
use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
    },
    Storage::Xps::{PRINT_WINDOW_FLAGS, PW_CLIENTONLY, PrintWindow},
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            SetThreadDpiAwarenessContext,
        },
        WindowsAndMessaging::{
            GetClientRect, GetWindowDisplayAffinity, IsIconic, PW_RENDERFULLCONTENT, WDA_NONE,
        },
    },
};

/// While it lives, this thread works in physical pixels on every monitor, so a
/// capture, a point on it and the input sent there agree at any display scale.
pub struct PhysicalPixels(DPI_AWARENESS_CONTEXT);

impl PhysicalPixels {
    pub fn new() -> Self {
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Default for PhysicalPixels {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}

/// The size of `window`'s client area.
pub fn client_size(window: HWND) -> Option<(u32, u32)> {
    let mut rect = RECT::default();
    unsafe { GetClientRect(window, &mut rect) }.ok()?;
    Some((
        u32::try_from(rect.right - rect.left).ok()?,
        u32::try_from(rect.bottom - rect.top).ok()?,
    ))
}

/// The screen point of a client-area pixel of `window`.
pub fn client_to_screen(window: HWND, (x, y): (u32, u32)) -> Option<(i32, i32)> {
    let mut point = POINT {
        x: i32::try_from(x).ok()?,
        y: i32::try_from(y).ok()?,
    };
    unsafe { ClientToScreen(window, &mut point) }
        .as_bool()
        .then_some((point.x, point.y))
}

/// Capture `window`'s client area. Refused for a minimised window and for one that
/// asks not to be captured (`SetWindowDisplayAffinity`), such as a protected video or
/// a password manager.
pub fn capture(window: HWND) -> Result<Frame, String> {
    let mut affinity = 0u32;
    if unsafe { GetWindowDisplayAffinity(window, &mut affinity) }.is_err() || affinity != WDA_NONE.0
    {
        return Err("the window asks not to be captured".into());
    }
    if unsafe { IsIconic(window) }.as_bool() {
        return Err("the window is minimised".into());
    }
    let (width, height) = client_size(window)
        .filter(|(width, height)| *width > 0 && *height > 0)
        .ok_or("the window has no area to capture")?;
    let failed = || "the window could not be captured".to_owned();
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return Err(failed());
        }
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
        let result = match bitmap {
            Ok(bitmap) if !bits.is_null() => {
                let previous = SelectObject(dc, HGDIOBJ(bitmap.0));
                let flags = PRINT_WINDOW_FLAGS(PW_CLIENTONLY.0 | PW_RENDERFULLCONTENT);
                let printed = PrintWindow(window, dc, flags).as_bool();
                let bgra = printed.then(|| {
                    std::slice::from_raw_parts(
                        bits.cast::<u8>(),
                        width as usize * height as usize * 4,
                    )
                    .to_vec()
                });
                SelectObject(dc, previous);
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                bgra.map(|bgra| Frame {
                    width,
                    height,
                    bgra,
                })
                .ok_or_else(failed)
            }
            Ok(bitmap) => {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                Err(failed())
            }
            Err(_) => Err(failed()),
        };
        let _ = DeleteDC(dc);
        result
    }
}
