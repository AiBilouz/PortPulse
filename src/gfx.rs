use std::ffi::c_void;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::ptr::{null, null_mut};

use crate::theme::with_alpha;
use crate::win32::{
    to_wide, to_wide_no_null, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject,
    GdipAddPathArc, GdipAddPathPolygon, GdipClosePathFigure, GdipCreateFont,
    GdipCreateFontFamilyFromName, GdipCreateFromHDC, GdipCreateLineBrushFromRect, GdipCreatePath,
    GdipCreatePen1, GdipCreateSolidFill, GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont,
    GdipDeleteFontFamily, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDeleteStringFormat, GdipDrawArc, GdipDrawEllipse, GdipDrawLine, GdipDrawLines,
    GdipDrawPath, GdipDrawRectangle, GdipDrawString, GdipFillEllipse, GdipFillPath,
    GdipFillRectangle, GdipGraphicsClear, GdipMeasureString, GdipResetClip, GdipSetClipRect,
    GdipSetPenDashStyle, GdipSetPenEndCap, GdipSetPenLineJoin, GdipSetPenStartCap,
    GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdipSetStringFormatAlign,
    GdipSetStringFormatFlags, GdipSetStringFormatLineAlign, GdipSetStringFormatTrimming,
    GdipSetTextRenderingHint, GdiplusShutdown, GdiplusStartup, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, COMBINE_MODE_REPLACE, DASH_STYLE_DOT, DIB_RGB_COLORS,
    FILL_MODE_ALTERNATE, FONT_STYLE_BOLD, FONT_STYLE_REGULAR, GdiplusStartupInput, HBITMAP, HDC,
    HGDIOBJ, LINEAR_GRADIENT_VERTICAL, LINE_CAP_ROUND, LINE_JOIN_ROUND, PIXEL_OFFSET_HIGH_QUALITY,
    PointF, RectF, SMOOTHING_MODE_ANTI_ALIAS, SRCCOPY, STRING_ALIGNMENT_CENTER,
    STRING_ALIGNMENT_FAR, STRING_ALIGNMENT_NEAR, STRING_FORMAT_FLAGS_NO_WRAP,
    STRING_TRIMMING_ELLIPSIS_CHARACTER, STRING_TRIMMING_ELLIPSIS_PATH, TEXT_RENDERING_CLEAR_TYPE,
    UNIT_PIXEL, WRAP_MODE_TILE_FLIP_XY,
};

pub struct GdiPlusGuard {
    token: usize,
}

impl GdiPlusGuard {
    pub fn init() -> Option<Self> {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: null(),
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token = 0usize;
        if unsafe { GdiplusStartup(&mut token, &input, null_mut()) } == 0 {
            Some(Self { token })
        } else {
            None
        }
    }
}

impl Drop for GdiPlusGuard {
    fn drop(&mut self) {
        unsafe {
            GdiplusShutdown(self.token);
        }
    }
}

pub struct Surface {
    pub hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u8,
    pub width: i32,
    pub height: i32,
}

impl Surface {
    pub fn new() -> Self {
        Self {
            hdc: null_mut(),
            bitmap: null_mut(),
            old_bitmap: null_mut(),
            bits: null_mut(),
            width: 0,
            height: 0,
        }
    }

    pub fn ensure_size(&mut self, ref_hdc: HDC, width: i32, height: i32) -> bool {
        let w = width.max(1);
        let h = height.max(1);
        if self.width == w && self.height == h && !self.hdc.is_null() {
            return false;
        }
        self.destroy();

        unsafe {
            let mem_dc = CreateCompatibleDC(ref_hdc);
            if mem_dc.is_null() {
                return false;
            }
            let mut bmi = BITMAPINFO::default();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(mem_dc);
                return false;
            }
            let old = SelectObject(mem_dc, bmp);
            self.hdc = mem_dc;
            self.bitmap = bmp;
            self.old_bitmap = old;
            self.bits = bits as *mut u8;
            self.width = w;
            self.height = h;
        }
        true
    }

    pub fn blit_to(&self, dst_hdc: HDC, dst_x: i32, dst_y: i32) {
        if self.hdc.is_null() || self.width <= 0 || self.height <= 0 {
            return;
        }
        unsafe {
            BitBlt(dst_hdc, dst_x, dst_y, self.width, self.height, self.hdc, 0, 0, SRCCOPY);
        }
    }

    pub fn save_bmp(&self, path: &str) -> std::io::Result<()> {
        if self.bits.is_null() || self.width <= 0 || self.height <= 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "surface uninitialized",
            ));
        }
        let w = self.width as usize;
        let h = self.height as usize;
        let row_bytes_out = (w * 3 + 3) & !3;
        let pixel_size = (row_bytes_out * h) as u32;
        let file_size = 54u32 + pixel_size;

        let file = File::create(path)?;
        let mut out = BufWriter::new(file);

        out.write_all(b"BM")?;
        out.write_all(&file_size.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&54u32.to_le_bytes())?;

        out.write_all(&40u32.to_le_bytes())?;
        out.write_all(&(self.width).to_le_bytes())?;
        out.write_all(&(self.height).to_le_bytes())?;
        out.write_all(&1u16.to_le_bytes())?;
        out.write_all(&24u16.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&pixel_size.to_le_bytes())?;
        out.write_all(&2835i32.to_le_bytes())?;
        out.write_all(&2835i32.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;

        let src = unsafe { std::slice::from_raw_parts(self.bits, w * h * 4) };
        let mut row = vec![0u8; row_bytes_out];
        for y in (0..h).rev() {
            let src_row = &src[y * w * 4..(y + 1) * w * 4];
            for x in 0..w {
                row[x * 3] = src_row[x * 4];
                row[x * 3 + 1] = src_row[x * 4 + 1];
                row[x * 3 + 2] = src_row[x * 4 + 2];
            }
            out.write_all(&row)?;
        }
        out.flush()
    }

    fn destroy(&mut self) {
        unsafe {
            if !self.hdc.is_null() {
                if !self.old_bitmap.is_null() {
                    SelectObject(self.hdc, self.old_bitmap);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap);
                }
                DeleteDC(self.hdc);
            }
        }
        self.hdc = null_mut();
        self.bitmap = null_mut();
        self.old_bitmap = null_mut();
        self.bits = null_mut();
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.destroy();
    }
}

pub struct FontCache {
    scale: f32,
    ui_family: *mut c_void,
    mono_family: *mut c_void,
    pub hero: *mut c_void,
    pub gauge: *mut c_void,
    pub title: *mut c_void,
    pub heading: *mut c_void,
    pub body: *mut c_void,
    pub body_bold: *mut c_void,
    pub small: *mut c_void,
    pub small_bold: *mut c_void,
    pub tiny: *mut c_void,
    pub mono: *mut c_void,
    pub mono_bold: *mut c_void,
    pub fmt_left_mid: *mut c_void,
    pub fmt_right_mid: *mut c_void,
    pub fmt_center_mid: *mut c_void,
    pub fmt_path_mid: *mut c_void,
}

impl FontCache {
    pub fn new(scale: f32) -> Self {
        let ui_family = create_family(&["Segoe UI", "Tahoma", "Arial"]);
        let mono_family = create_family(&["Cascadia Mono", "Consolas", "Courier New"]);

        Self {
            scale,
            ui_family,
            mono_family,
            hero: create_font(ui_family, 21.0 * scale, FONT_STYLE_BOLD),
            gauge: create_font(ui_family, 16.5 * scale, FONT_STYLE_BOLD),
            title: create_font(ui_family, 15.0 * scale, FONT_STYLE_BOLD),
            heading: create_font(ui_family, 13.0 * scale, FONT_STYLE_BOLD),
            body: create_font(ui_family, 12.2 * scale, FONT_STYLE_REGULAR),
            body_bold: create_font(ui_family, 12.2 * scale, FONT_STYLE_BOLD),
            small: create_font(ui_family, 11.2 * scale, FONT_STYLE_REGULAR),
            small_bold: create_font(ui_family, 11.2 * scale, FONT_STYLE_BOLD),
            tiny: create_font(ui_family, 10.0 * scale, FONT_STYLE_REGULAR),
            mono: create_font(mono_family, 11.8 * scale, FONT_STYLE_REGULAR),
            mono_bold: create_font(ui_family, 12.2 * scale, FONT_STYLE_BOLD),
            fmt_left_mid: create_format(STRING_ALIGNMENT_NEAR, STRING_ALIGNMENT_CENTER, STRING_TRIMMING_ELLIPSIS_CHARACTER),
            fmt_right_mid: create_format(STRING_ALIGNMENT_FAR, STRING_ALIGNMENT_CENTER, STRING_TRIMMING_ELLIPSIS_CHARACTER),
            fmt_center_mid: create_format(STRING_ALIGNMENT_CENTER, STRING_ALIGNMENT_CENTER, STRING_TRIMMING_ELLIPSIS_CHARACTER),
            fmt_path_mid: create_format(STRING_ALIGNMENT_NEAR, STRING_ALIGNMENT_CENTER, STRING_TRIMMING_ELLIPSIS_PATH),
        }
    }

    pub fn ensure_scale(&mut self, scale: f32) {
        if (self.scale - scale).abs() > 0.01 {
            *self = Self::new(scale);
        }
    }
}

impl Drop for FontCache {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.hero,
                self.gauge,
                self.title,
                self.heading,
                self.body,
                self.body_bold,
                self.small,
                self.small_bold,
                self.tiny,
                self.mono,
                self.mono_bold,
            ] {
                if !f.is_null() {
                    GdipDeleteFont(f);
                }
            }
            for fmt in [
                self.fmt_left_mid,
                self.fmt_right_mid,
                self.fmt_center_mid,
                self.fmt_path_mid,
            ] {
                if !fmt.is_null() {
                    GdipDeleteStringFormat(fmt);
                }
            }
            if !self.ui_family.is_null() {
                GdipDeleteFontFamily(self.ui_family);
            }
            if !self.mono_family.is_null() {
                GdipDeleteFontFamily(self.mono_family);
            }
        }
    }
}

fn create_family(names: &[&str]) -> *mut c_void {
    for name in names {
        let w = to_wide(name);
        let mut fam = null_mut();
        if unsafe { GdipCreateFontFamilyFromName(w.as_ptr(), null_mut(), &mut fam) } == 0
            && !fam.is_null()
        {
            return fam;
        }
    }
    null_mut()
}

fn create_font(family: *mut c_void, px: f32, style: i32) -> *mut c_void {
    let mut font = null_mut();
    if !family.is_null() {
        unsafe {
            GdipCreateFont(family, px.max(8.0), style, UNIT_PIXEL, &mut font);
        }
    }
    font
}

fn create_format(align: i32, line_align: i32, trimming: i32) -> *mut c_void {
    let mut fmt = null_mut();
    unsafe {
        if GdipCreateStringFormat(STRING_FORMAT_FLAGS_NO_WRAP, 0, &mut fmt) == 0 && !fmt.is_null() {
            GdipSetStringFormatAlign(fmt, align);
            GdipSetStringFormatLineAlign(fmt, line_align);
            GdipSetStringFormatTrimming(fmt, trimming);
            GdipSetStringFormatFlags(fmt, STRING_FORMAT_FLAGS_NO_WRAP);
        }
    }
    fmt
}

pub struct Canvas {
    g: *mut c_void,
}

impl Canvas {
    pub fn from_hdc(hdc: HDC) -> Option<Self> {
        let mut g = null_mut();
        if unsafe { GdipCreateFromHDC(hdc, &mut g) } != 0 || g.is_null() {
            return None;
        }
        unsafe {
            GdipSetSmoothingMode(g, SMOOTHING_MODE_ANTI_ALIAS);
            GdipSetTextRenderingHint(g, TEXT_RENDERING_CLEAR_TYPE);
            GdipSetPixelOffsetMode(g, PIXEL_OFFSET_HIGH_QUALITY);
        }
        Some(Self { g })
    }

    pub fn clear(&self, argb: u32) {
        unsafe {
            GdipGraphicsClear(self.g, argb);
        }
    }

    pub fn set_clip(&self, r: RectF) {
        unsafe {
            GdipSetClipRect(
                self.g,
                r.x,
                r.y,
                r.width.max(0.0),
                r.height.max(0.0),
                COMBINE_MODE_REPLACE,
            );
        }
    }

    pub fn reset_clip(&self) {
        unsafe {
            GdipResetClip(self.g);
        }
    }

    pub fn fill_rect(&self, r: RectF, argb: u32) {
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        unsafe {
            let mut brush = null_mut();
            if GdipCreateSolidFill(argb, &mut brush) == 0 && !brush.is_null() {
                GdipFillRectangle(self.g, brush, r.x, r.y, r.width, r.height);
                GdipDeleteBrush(brush);
            }
        }
    }

    pub fn stroke_rect(&self, r: RectF, argb: u32, width: f32) {
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(argb, width, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                GdipDrawRectangle(self.g, pen, r.x, r.y, r.width, r.height);
                GdipDeletePen(pen);
            }
        }
    }

    pub fn fill_round_rect(&self, r: RectF, radius: f32, argb: u32) {
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        let rad = radius.min(r.width * 0.5).min(r.height * 0.5);
        if rad < 0.8 {
            self.fill_rect(r, argb);
            return;
        }
        if let Some(path) = build_round_rect_path(r, rad) {
            unsafe {
                let mut brush = null_mut();
                if GdipCreateSolidFill(argb, &mut brush) == 0 && !brush.is_null() {
                    GdipFillPath(self.g, brush, path);
                    GdipDeleteBrush(brush);
                }
                GdipDeletePath(path);
            }
        }
    }

    pub fn fill_round_gradient_v(&self, r: RectF, radius: f32, top_argb: u32, bot_argb: u32) {
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        let rad = radius.min(r.width * 0.5).min(r.height * 0.5);
        if rad < 0.8 || r.width < 2.0 || r.height < 2.0 {
            self.fill_rect(r, top_argb);
            return;
        }
        if let Some(path) = build_round_rect_path(r, rad) {
            unsafe {
                let mut brush = null_mut();
                let rc = GdipCreateLineBrushFromRect(
                    &r,
                    top_argb,
                    bot_argb,
                    LINEAR_GRADIENT_VERTICAL,
                    WRAP_MODE_TILE_FLIP_XY,
                    &mut brush,
                );
                if rc == 0 && !brush.is_null() {
                    GdipFillPath(self.g, brush, path);
                    GdipDeleteBrush(brush);
                } else {
                    self.fill_round_rect(r, radius, top_argb);
                }
                GdipDeletePath(path);
            }
        }
    }

    pub fn stroke_round_rect(&self, r: RectF, radius: f32, argb: u32, width: f32) {
        if r.width <= 0.0 || r.height <= 0.0 {
            return;
        }
        let rad = radius.min(r.width * 0.5).min(r.height * 0.5);
        if rad < 0.8 {
            self.stroke_rect(r, argb, width);
            return;
        }
        if let Some(path) = build_round_rect_path(r, rad) {
            unsafe {
                let mut pen = null_mut();
                if GdipCreatePen1(argb, width, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                    GdipDrawPath(self.g, pen, path);
                    GdipDeletePen(pen);
                }
                GdipDeletePath(path);
            }
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, argb: u32) {
        unsafe {
            let mut brush = null_mut();
            if GdipCreateSolidFill(argb, &mut brush) == 0 && !brush.is_null() {
                GdipFillEllipse(self.g, brush, cx - r, cy - r, r * 2.0, r * 2.0);
                GdipDeleteBrush(brush);
            }
        }
    }

    pub fn stroke_circle(&self, cx: f32, cy: f32, r: f32, argb: u32, width: f32) {
        unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(argb, width, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                GdipDrawEllipse(self.g, pen, cx - r, cy - r, r * 2.0, r * 2.0);
                GdipDeletePen(pen);
            }
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, argb: u32, width: f32) {
        unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(argb, width, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                GdipSetPenStartCap(pen, LINE_CAP_ROUND);
                GdipSetPenEndCap(pen, LINE_CAP_ROUND);
                GdipDrawLine(self.g, pen, x1, y1, x2, y2);
                GdipDeletePen(pen);
            }
        }
    }

    pub fn draw_dotted_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, argb: u32, width: f32) {
        unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(argb, width, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                GdipSetPenDashStyle(pen, DASH_STYLE_DOT);
                GdipDrawLine(self.g, pen, x1, y1, x2, y2);
                GdipDeletePen(pen);
            }
        }
    }

    /// Renders a sleek anti-aliased circular arc progress ring gauge.
    pub fn draw_ring_gauge(
        &self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        pct_0_100: f32,
        track_col: u32,
        arc_col: u32,
    ) {
        let d = radius * 2.0;
        let x = cx - radius;
        let y = cy - radius;
        self.stroke_circle(cx, cy, radius, track_col, thickness);

        let sweep = (pct_0_100.clamp(0.0, 100.0) / 100.0) * 360.0;
        if sweep < 0.8 {
            return;
        }
        unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(arc_col, thickness, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                GdipSetPenStartCap(pen, LINE_CAP_ROUND);
                GdipSetPenEndCap(pen, LINE_CAP_ROUND);
                GdipDrawArc(self.g, pen, x, y, d, d, -90.0, sweep);
                GdipDeletePen(pen);
            }
        }
    }

    /// Renders an anti-aliased gradient-filled telemetry area sparkline chart.
    pub fn draw_area_series(
        &self,
        bounds: RectF,
        values: &[f32],
        max_capacity: usize,
        y_max: f32,
        line_color: u32,
        line_width: f32,
    ) {
        if values.len() < 2 || bounds.width < 8.0 || bounds.height < 8.0 {
            return;
        }
        let denom = y_max.max(1e-4);
        let _ = max_capacity;
        let slots = (values.len().max(2) - 1) as f32;

        let mut pts = Vec::with_capacity(values.len());
        for (i, &v) in values.iter().enumerate() {
            let frac_x = i as f32 / slots;
            let frac_y = (v / denom).clamp(0.0, 1.0);
            let px = bounds.x + frac_x * bounds.width;
            let py = bounds.bottom() - frac_y * bounds.height;
            pts.push(PointF { x: px, y: py });
        }

        // Closed polygon from curve down to baseline for smooth vertical gradient fill
        let mut poly = Vec::with_capacity(pts.len() + 2);
        poly.extend_from_slice(&pts);
        poly.push(PointF {
            x: pts.last().unwrap().x,
            y: bounds.bottom(),
        });
        poly.push(PointF {
            x: pts.first().unwrap().x,
            y: bounds.bottom(),
        });

        unsafe {
            let mut path = null_mut();
            if GdipCreatePath(FILL_MODE_ALTERNATE, &mut path) == 0 && !path.is_null() {
                GdipAddPathPolygon(path, poly.as_ptr(), poly.len() as i32);
                GdipClosePathFigure(path);
                let mut brush = null_mut();
                let rc = GdipCreateLineBrushFromRect(
                    &bounds,
                    with_alpha(line_color, 72),
                    with_alpha(line_color, 4),
                    LINEAR_GRADIENT_VERTICAL,
                    WRAP_MODE_TILE_FLIP_XY,
                    &mut brush,
                );
                if rc == 0 && !brush.is_null() {
                    GdipFillPath(self.g, brush, path);
                    GdipDeleteBrush(brush);
                }
                GdipDeletePath(path);
            }

            let mut pen = null_mut();
            if GdipCreatePen1(line_color, line_width, UNIT_PIXEL, &mut pen) == 0 && !pen.is_null() {
                GdipSetPenStartCap(pen, LINE_CAP_ROUND);
                GdipSetPenEndCap(pen, LINE_CAP_ROUND);
                GdipSetPenLineJoin(pen, LINE_JOIN_ROUND);
                GdipDrawLines(self.g, pen, pts.as_ptr(), pts.len() as i32);
                GdipDeletePen(pen);
            }
        }

        // Glowing live terminal dot on rightmost data point
        if let Some(last) = pts.last() {
            self.fill_circle(last.x, last.y, line_width * 2.1, with_alpha(line_color, 85));
            self.fill_circle(last.x, last.y, line_width * 1.15, line_color);
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        rect: RectF,
        font: *mut c_void,
        fmt: *mut c_void,
        argb: u32,
    ) {
        if text.is_empty() || font.is_null() || rect.width <= 1.0 || rect.height <= 1.0 {
            return;
        }
        let w = to_wide_no_null(text);
        unsafe {
            let mut brush = null_mut();
            if GdipCreateSolidFill(argb, &mut brush) == 0 && !brush.is_null() {
                GdipDrawString(self.g, w.as_ptr(), w.len() as i32, font, &rect, fmt, brush);
                GdipDeleteBrush(brush);
            }
        }
    }

    pub fn measure_text_width(&self, text: &str, font: *mut c_void, fmt: *mut c_void) -> f32 {
        if text.is_empty() || font.is_null() {
            return 0.0;
        }
        let w = to_wide_no_null(text);
        let layout = RectF::new(0.0, 0.0, 4000.0, 200.0);
        let mut bbox = RectF::default();
        let mut fitted = 0i32;
        let mut lines = 0i32;
        unsafe {
            GdipMeasureString(
                self.g,
                w.as_ptr(),
                w.len() as i32,
                font,
                &layout,
                fmt,
                &mut bbox,
                &mut fitted,
                &mut lines,
            );
        }
        bbox.width
    }

    // ---------- Crisp anti-aliased vector UI icons ----------

    pub fn draw_pulse_logo(&self, x: f32, y: f32, size: f32) {
        let bg = RectF::new(x, y, size, size);
        self.fill_round_gradient_v(bg, size * 0.24, 0xFF10242A, 0xFF0A1118);
        self.stroke_round_rect(bg, size * 0.24, 0xFF1E4D4A, 1.0);
        self.stroke_circle(x + size * 0.5, y + size * 0.5, size * 0.30, 0x5510B981, 1.2);

        let pts = [
            PointF { x: x + size * 0.14, y: y + size * 0.53 },
            PointF { x: x + size * 0.31, y: y + size * 0.53 },
            PointF { x: x + size * 0.40, y: y + size * 0.27 },
            PointF { x: x + size * 0.51, y: y + size * 0.74 },
            PointF { x: x + size * 0.62, y: y + size * 0.39 },
            PointF { x: x + size * 0.70, y: y + size * 0.53 },
            PointF { x: x + size * 0.85, y: y + size * 0.53 },
        ];
        unsafe {
            let mut pen = null_mut();
            if GdipCreatePen1(0xFF10B981, (size * 0.085).max(1.8), UNIT_PIXEL, &mut pen) == 0
                && !pen.is_null()
            {
                GdipSetPenStartCap(pen, LINE_CAP_ROUND);
                GdipSetPenEndCap(pen, LINE_CAP_ROUND);
                GdipSetPenLineJoin(pen, LINE_JOIN_ROUND);
                GdipDrawLines(self.g, pen, pts.as_ptr(), pts.len() as i32);
                GdipDeletePen(pen);
            }
        }
        self.fill_circle(x + size * 0.85, y + size * 0.53, (size * 0.065).max(1.6), 0xFF38BDF8);
    }

    pub fn draw_search_icon(&self, cx: f32, cy: f32, size: f32, color: u32) {
        let r = size * 0.31;
        let ox = cx - size * 0.08;
        let oy = cy - size * 0.08;
        self.stroke_circle(ox, oy, r, color, (size * 0.12).max(1.4));
        let d = r * 0.72;
        self.draw_line(
            ox + d,
            oy + d,
            cx + size * 0.36,
            cy + size * 0.36,
            color,
            (size * 0.13).max(1.5),
        );
    }

    pub fn draw_sort_chevron(&self, cx: f32, cy: f32, size: f32, desc: bool, color: u32) {
        let hw = size * 0.44;
        let hh = size * 0.26;
        let w = (size * 0.16).max(1.4);
        if desc {
            self.draw_line(cx - hw, cy - hh, cx, cy + hh, color, w);
            self.draw_line(cx, cy + hh, cx + hw, cy - hh, color, w);
        } else {
            self.draw_line(cx - hw, cy + hh, cx, cy - hh, color, w);
            self.draw_line(cx, cy - hh, cx + hw, cy + hh, color, w);
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                GdipDeleteGraphics(self.g);
            }
        }
    }
}

fn build_round_rect_path(r: RectF, rad: f32) -> Option<*mut c_void> {
    let mut path = null_mut();
    let d = rad * 2.0;
    unsafe {
        if GdipCreatePath(FILL_MODE_ALTERNATE, &mut path) != 0 || path.is_null() {
            return None;
        }
        GdipAddPathArc(path, r.x, r.y, d, d, 180.0, 90.0);
        GdipAddPathArc(path, r.right() - d, r.y, d, d, 270.0, 90.0);
        GdipAddPathArc(path, r.right() - d, r.bottom() - d, d, d, 0.0, 90.0);
        GdipAddPathArc(path, r.x, r.bottom() - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(path);
    }
    Some(path)
}
