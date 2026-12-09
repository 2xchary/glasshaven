//! Shared drawing resources: Direct2D, DirectWrite and WIC factories, text
//! styles and an app-icon cache. Created once and shared by every dock.

use std::collections::HashMap;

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
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
    WICBitmapCacheOnLoad, WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut, WICBitmapUsePremultipliedAlpha,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassLongPtrW, SendMessageTimeoutW, GCLP_HICON, HICON, ICON_BIG, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_GETICON,
};

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r: r as f32 / 255.0, g: g as f32 / 255.0, b: b as f32 / 255.0, a }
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
            })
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
}
