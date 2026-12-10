//! Shared drawing resources: Direct2D, DirectWrite and WIC factories, text
//! styles and an app-icon cache. Created once and shared by every dock.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::Graphics::Direct2D::{D2D1CreateFactory, ID2D1Factory, D2D1_FACTORY_TYPE_SINGLE_THREADED};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_STRETCH_NORMAL,
    DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
    DWRITE_WORD_WRAPPING_NO_WRAP,
};
use windows::Win32::Graphics::Gdi::{DeleteObject, HPALETTE};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory, WICRect,
    WICBitmapCacheOnLoad, WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICBitmapUsePremultipliedAlpha,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassLongPtrW, SendMessageTimeoutW, SystemParametersInfoW, GCLP_HICON, HICON, ICON_BIG, SMTO_ABORTIFHUNG,
    SMTO_BLOCK, SPI_GETDESKWALLPAPER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_GETICON,
};
use windows::Win32::Graphics::Gdi::{GetSysColor, COLOR_DESKTOP};

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
}

/// Monotone icons: every app icon redrawn as a white glass cut-out (its shape
/// and details kept, its colours dropped), so the dock suits any wallpaper.
static MONOTONE: AtomicBool = AtomicBool::new(false);
/// The cut-out colour as 0xRRGGBB: white unless config.json sets icon_tint.
pub const DEFAULT_TINT: u32 = 0xFFFFFF;
static TINT: AtomicU32 = AtomicU32::new(DEFAULT_TINT);

/// Sets the icon style. True if it changed (icons then need fetching again).
pub fn set_icon_style(monotone: bool, tint: u32) -> bool {
    let was_mono = MONOTONE.swap(monotone, Ordering::SeqCst);
    let was_tint = TINT.swap(tint, Ordering::SeqCst);
    was_mono != monotone || (monotone && was_tint != tint)
}

pub fn monotone() -> bool {
    MONOTONE.load(Ordering::SeqCst)
}

/// "#RRGGBB" (or "RRGGBB") as 0xRRGGBB.
pub fn parse_hex(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    if h.len() == 6 { u32::from_str_radix(h, 16).ok() } else { None }
}

pub struct Gfx {
    pub d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub wic: IWICImagingFactory,
    pub text_center: IDWriteTextFormat,
    pub text_right_bold: IDWriteTextFormat,
    pub text_right_small: IDWriteTextFormat,
    icons: HashMap<String, Option<IWICBitmap>>,
    formats: HashMap<(u32, i32, i32), IDWriteTextFormat>,
    /// The wallpaper last measured (file and its change time, or a solid colour).
    wallpaper_key: String,
}


impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let fmt = |size: f32, weight: DWRITE_FONT_WEIGHT, align: DWRITE_TEXT_ALIGNMENT| -> Result<IDWriteTextFormat> {
                let f = dw.CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )?;
                f.SetTextAlignment(align)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                Ok(f)
            };
            Ok(Self {
                text_center: fmt(12.0, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_CENTER)?,
                text_right_bold: fmt(12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                text_right_small: fmt(11.0, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_TEXT_ALIGNMENT_TRAILING)?,
                d2d,
                dw,
                wic,
                icons: HashMap::new(),
                formats: HashMap::new(),
                wallpaper_key: String::new(),
            })
        }
    }

    /// Measures the wallpaper's brightness when it has changed, so the glass can
    /// thicken its wash on a light one (see glass::set_backdrop). Cheap when
    /// nothing changed: only the file's path and change time are read. True if
    /// the glass needs repainting.
    pub fn refresh_backdrop(&mut self) -> bool {
        let mut buf = [0u16; 520];
        let path = unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETDESKWALLPAPER,
                buf.len() as u32,
                Some(buf.as_mut_ptr() as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)])
        };
        let modified = std::fs::metadata(&path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        let (key, brightness) = match modified {
            Some(t) => {
                let key = format!("{path}|{t}");
                if key == self.wallpaper_key {
                    return false;
                }
                (key, self.image_brightness(&path))
            }
            // No picture: a plain background colour.
            None => {
                let c = unsafe { GetSysColor(COLOR_DESKTOP) };
                let (r, g, b) = ((c & 255) as f32, ((c >> 8) & 255) as f32, ((c >> 16) & 255) as f32);
                (format!("colour|{c}"), Some((0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0))
            }
        };
        if key == self.wallpaper_key {
            return false;
        }
        self.wallpaper_key = key;
        if let Some(b) = brightness {
            println!("wallpaper brightness {b:.2}");
        }
        brightness.is_some_and(crate::glass::set_backdrop)
    }

    /// Average brightness (0 to 1) of a picture, read at a tiny size.
    fn image_brightness(&self, path: &str) -> Option<f32> {
        let bmp = self.load_image(path, 64, 36)?;
        unsafe {
            let lock = bmp.Lock(&WICRect { X: 0, Y: 0, Width: 64, Height: 36 }, 1).ok()?;
            let stride = lock.GetStride().ok()? as usize;
            let (mut size, mut ptr) = (0u32, std::ptr::null_mut::<u8>());
            lock.GetDataPointer(&mut size, &mut ptr).ok()?;
            if ptr.is_null() {
                return None;
            }
            let data = std::slice::from_raw_parts(ptr, size as usize);
            let mut sum = 0.0f32;
            for y in 0..36 {
                for x in 0..64 {
                    let i = y * stride + x * 4;
                    sum += 0.0722 * data[i] as f32 + 0.7152 * data[i + 1] as f32 + 0.2126 * data[i + 2] as f32;
                }
            }
            Some(sum / (64.0 * 36.0 * 255.0))
        }
    }

    /// A text style, made once and reused: size in DIPs, weight (400 normal,
    /// 600 semibold, 700 bold), and alignment (-1 left, 0 center, 1 right).
    /// Text that doesn't fit is cut with "…".
    pub fn format(&mut self, size: f32, weight: i32, align: i32) -> Option<IDWriteTextFormat> {
        let key = ((size * 10.0) as u32, weight, align);
        if let Some(f) = self.formats.get(&key) {
            return Some(f.clone());
        }
        unsafe {
            let f = self
                .dw
                .CreateTextFormat(
                    w!("Segoe UI Variable Text"),
                    None,
                    DWRITE_FONT_WEIGHT(weight),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("en-us"),
                )
                .ok()?;
            let a = match align {
                0 => DWRITE_TEXT_ALIGNMENT_CENTER,
                1 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                _ => DWRITE_TEXT_ALIGNMENT_LEADING,
            };
            f.SetTextAlignment(a).ok()?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER).ok()?;
            f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP).ok()?;
            let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 };
            let sign = self.dw.CreateEllipsisTrimmingSign(&f).ok();
            f.SetTrimming(&trim, sign.as_ref()).ok()?;
            self.formats.insert(key, f.clone());
            Some(f)
        }
    }

    /// Decodes a picture file (game cover art) at the size it will be shown,
    /// so a large source image never sits in memory at full size.
    pub fn load_image(&self, path: &str, width_px: u32, height_px: u32) -> Option<IWICBitmap> {
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let decoder = self
                .wic
                .CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    windows::Win32::Foundation::GENERIC_READ,
                    windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand,
                )
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let scaler = self.wic.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&frame, width_px, height_px, windows::Win32::Graphics::Imaging::WICBitmapInterpolationModeFant)
                .ok()?;
            let conv = self.wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &scaler,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;
            self.wic.CreateBitmapFromSource(&conv, WICBitmapCacheOnLoad).ok()
        }
    }

    /// Width and height of a picture file, read from its header only.
    pub fn image_size(&self, path: &str) -> Option<(u32, u32)> {
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let decoder = self
                .wic
                .CreateDecoderFromFilename(
                    PCWSTR(wide.as_ptr()),
                    None,
                    windows::Win32::Foundation::GENERIC_READ,
                    windows::Win32::Graphics::Imaging::WICDecodeMetadataCacheOnDemand,
                )
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h).ok()?;
            Some((w, h))
        }
    }

    /// The app's icon at exactly `px` pixels (so it is never scaled up and blurry),
    /// looked up once per exe and size.
    pub fn icon(&mut self, exe: &str, hwnd: Option<HWND>, px: i32) -> Option<IWICBitmap> {
        let px = px.clamp(16, 256);
        let key = format!("{exe}|{px}");
        if let Some(cached) = self.icons.get(&key) {
            return cached.clone();
        }
        let bmp = self.icon_from_exe(exe, px).or_else(|| hwnd.and_then(|h| self.icon_from_window(h)));
        if monotone() {
            // Tinted in place: no second copy of the icon is kept.
            if let Some(b) = &bmp {
                tint_icon(b, TINT.load(Ordering::SeqCst));
            }
        }
        self.icons.insert(key, bmp.clone());
        bmp
    }

    fn icon_from_exe(&self, exe: &str, px: i32) -> Option<IWICBitmap> {
        if exe.is_empty() || exe.to_ascii_lowercase().ends_with("applicationframehost.exe") {
            return None;
        }
        let wide: Vec<u16> = exe.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let factory: IShellItemImageFactory = SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None).ok()?;
            let hbmp = factory.GetImage(SIZE { cx: px, cy: px }, SIIGBF_ICONONLY).ok()?;
            let wic_bmp = self.wic.CreateBitmapFromHBITMAP(hbmp, HPALETTE::default(), WICBitmapUsePremultipliedAlpha);
            let _ = DeleteObject(hbmp);
            self.to_pbgra(&wic_bmp.ok()?)
        }
    }

    fn icon_from_window(&self, hwnd: HWND) -> Option<IWICBitmap> {
        unsafe {
            let mut result = 0usize;
            SendMessageTimeoutW(
                hwnd,
                WM_GETICON,
                WPARAM(ICON_BIG as usize),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                60,
                Some(&mut result),
            );
            if result == 0 {
                result = GetClassLongPtrW(hwnd, GCLP_HICON);
            }
            if result == 0 {
                return None;
            }
            let bmp = self.wic.CreateBitmapFromHICON(HICON(result as _)).ok()?;
            self.to_pbgra(&bmp)
        }
    }

    fn to_pbgra(&self, src: &IWICBitmap) -> Option<IWICBitmap> {
        unsafe {
            let conv = self.wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                src,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;
            self.wic.CreateBitmapFromSource(&conv, WICBitmapCacheOnLoad).ok()
        }
    }

    pub fn forget_icons_except(&mut self, keep: &[String]) {
        self.icons.retain(|k, _| keep.iter().any(|e| k.rsplit_once('|').map(|(exe, _)| exe) == Some(e.as_str())));
    }

    /// Drops every cached icon, so the next paint fetches them in the current
    /// style (and the old style's icons are freed, not kept alongside).
    pub fn forget_all_icons(&mut self) {
        self.icons.clear();
    }
}

/// Redraws an icon (32bpp premultiplied BGRA, changed in place) as a line
/// glyph, like the dock's own buttons: one colour (white unless set), a crisp
/// outline round its shape, its inner details (anything clearly lighter or
/// darker than its main fill) solid, and the main fill left as faint glass.
/// With no colour of its own, it fits any wallpaper.
fn tint_icon(bmp: &IWICBitmap, tint: u32) {
    let c = [((tint >> 16) & 255) as f32, ((tint >> 8) & 255) as f32, (tint & 255) as f32];
    // Opacity of the main fill: just enough to show the shape is solid.
    const FLOOR: f32 = 0.24;
    // Opacity of the outline and details: bright, but still a little see-through.
    const TOP: f32 = 0.86;
    unsafe {
        let (mut w, mut h) = (0u32, 0u32);
        if bmp.GetSize(&mut w, &mut h).is_err() || w == 0 || h == 0 {
            return;
        }
        let Ok(lock) = bmp.Lock(&WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 }, 3) else { return };
        let Ok(stride) = lock.GetStride() else { return };
        let (mut size, mut ptr) = (0u32, std::ptr::null_mut::<u8>());
        if lock.GetDataPointer(&mut size, &mut ptr).is_err() || ptr.is_null() {
            return;
        }
        let data = std::slice::from_raw_parts_mut(ptr, size as usize);
        let at = |x: u32, y: u32| (y * stride + x * 4) as usize;
        // Brightness of a pixel (0 to 1), with its colour un-premultiplied.
        let luma = |p: &[u8]| -> Option<f32> {
            let a = p[3] as f32;
            if a < 24.0 {
                return None;
            }
            Some((0.0722 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.2126 * p[2] as f32) / a)
        };
        // The icon's main fill: the most common brightness among its solid pixels.
        let mut bins = [0u32; 32];
        for y in 0..h {
            for x in 0..w {
                let i = at(x, y);
                if let Some(l) = luma(&data[i..i + 4]) {
                    bins[((l * 31.0).round() as usize).min(31)] += 1;
                }
            }
        }
        let fill = bins.iter().enumerate().max_by_key(|(_, n)| **n).map(|(b, _)| b as f32 / 31.0).unwrap_or(0.5);
        // Alpha alone (a copy, freed at the end), to find the outline.
        let alpha: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| data[at(x, y) + 3]).collect();
        // Outline width: about 1.5 px at the dock's 24 px icons, scaled with size.
        let r = ((w as f32 / 16.0).round() as i32).clamp(1, 4);
        for y in 0..h {
            for x in 0..w {
                let i = at(x, y);
                let a = data[i + 3] as f32 / 255.0;
                if a == 0.0 {
                    continue;
                }
                // Outline: how close a see-through pixel is.
                let mut min_a = 255u8;
                for dy in -r..=r {
                    for dx in -r..=r {
                        if dx * dx + dy * dy > r * r {
                            continue;
                        }
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        let n = if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            0
                        } else {
                            alpha[(ny as u32 * w + nx as u32) as usize]
                        };
                        min_a = min_a.min(n);
                    }
                }
                let edge = 1.0 - min_a as f32 / 255.0;
                // Details: anything clearly lighter or darker than the main fill.
                let l = luma(&data[i..i + 4]).unwrap_or(fill);
                let detail = (((l - fill).abs() - 0.10) / 0.12).clamp(0.0, 1.0);
                let a = a * (FLOOR + (TOP - FLOOR) * edge.max(detail));
                // Stored as B, G, R, A, premultiplied by alpha.
                data[i] = (c[2] * a) as u8;
                data[i + 1] = (c[1] * a) as u8;
                data[i + 2] = (c[0] * a) as u8;
                data[i + 3] = (255.0 * a) as u8;
            }
        }
    }
}
