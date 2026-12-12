use std::ffi::c_void;

use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
};

const BYTES_PER_PIXEL: usize = 4;

struct ScreenDc(HDC);

impl ScreenDc {
    fn acquire() -> Result<Self, String> {
        let dc = unsafe { GetDC(None) };
        if dc.is_invalid() {
            return Err("GetDC failed".into());
        }
        Ok(Self(dc))
    }
}

impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

struct MemoryDc(HDC);

impl MemoryDc {
    fn create(screen_dc: HDC) -> Result<Self, String> {
        let dc = unsafe { CreateCompatibleDC(screen_dc) };
        if dc.is_invalid() {
            return Err("CreateCompatibleDC failed".into());
        }
        Ok(Self(dc))
    }
}

impl Drop for MemoryDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct OwnedBitmap(HBITMAP);

impl OwnedBitmap {
    fn create(screen_dc: HDC, w: i32, h: i32) -> Result<Self, String> {
        let bitmap = unsafe { CreateCompatibleBitmap(screen_dc, w, h) };
        if bitmap.is_invalid() {
            return Err("CreateCompatibleBitmap failed".into());
        }
        Ok(Self(bitmap))
    }
}

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0);
        }
    }
}

struct SelectedObject {
    dc: HDC,
    previous: HGDIOBJ,
}

impl SelectedObject {
    fn select(dc: HDC, bitmap: HBITMAP) -> Result<Self, String> {
        let previous = unsafe { SelectObject(dc, bitmap) };
        if previous.is_invalid() {
            return Err("SelectObject failed".into());
        }
        Ok(Self { dc, previous })
    }
}

impl Drop for SelectedObject {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.previous);
        }
    }
}

/// A captured screen rectangle: the BMP file bytes for OCR plus the raw
/// top-down BGRA pixels, which the appearance sampling works from.
pub struct CapturedRect {
    pub bmp: Vec<u8>,
    pub pixels: Vec<u8>,
    pub width: i32,
    pub height: i32,
}

/// Capture a screen rectangle (virtual-screen coordinates).
pub fn capture_rect(x: i32, y: i32, w: i32, h: i32) -> Result<CapturedRect, String> {
    if w <= 0 || h <= 0 {
        return Err("capture size must be positive".into());
    }
    let pixel_len = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(BYTES_PER_PIXEL))
        .ok_or("capture size is too large")?;

    let screen_dc = ScreenDc::acquire()?;
    let memory_dc = MemoryDc::create(screen_dc.0)?;
    let bitmap = OwnedBitmap::create(screen_dc.0, w, h)?;
    let selection = SelectedObject::select(memory_dc.0, bitmap.0)?;
    let blit = unsafe { BitBlt(memory_dc.0, 0, 0, w, h, screen_dc.0, x, y, SRCCOPY) };
    drop(selection);
    blit.map_err(|e| format!("BitBlt failed: {e}"))?;

    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: 40,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut pixels = vec![0u8; pixel_len];
    let copied_scanlines = unsafe {
        GetDIBits(
            screen_dc.0,
            bitmap.0,
            0,
            h as u32,
            Some(pixels.as_mut_ptr().cast::<c_void>()),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    if copied_scanlines == 0 {
        return Err("GetDIBits failed".into());
    }

    let bmp = crate::capture::build_bmp_bytes(w as u32, h as u32, &pixels);
    Ok(CapturedRect {
        bmp,
        pixels,
        width: w,
        height: h,
    })
}

/// Capture a screen rectangle (virtual-screen coordinates) and return BMP file bytes (top-down BGRA).
pub fn capture_rect_bmp(x: i32, y: i32, w: i32, h: i32) -> Result<Vec<u8>, String> {
    capture_rect(x, y, w, h).map(|captured| captured.bmp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_size_is_err() {
        assert!(capture_rect_bmp(0, 0, 0, 0).is_err());
    }

    #[test]
    fn negative_size_is_err() {
        assert!(capture_rect_bmp(0, 0, -1, 10).is_err());
        assert!(capture_rect_bmp(0, 0, 10, -1).is_err());
    }
}
