//! Rendering: compose key (90x90) and side-strip (60x270) images and pack them
//! into the device's native RGB565 little-endian format.
//!
//! Deliberately tiny: an in-house RGB888 canvas plus `fontdue` for glyphs. No
//! shape/path library — a cell is a background fill plus one or two text lines.
//!
//! A shared cockpit panel. Amber Segment7 windows, DIN legends and recessed
//! status lights. Narrow DIN digits keep radio channels and side strips legible.

use fontdue::Font;

use crate::device::{KEY_SIZE, SIDE_H, SIDE_W};

const TEXT_FONT: &[u8] = include_bytes!("../assets/fonts/D-DIN-Bold.otf");
const NARROW_FONT: &[u8] = include_bytes!("../assets/fonts/D-DINCondensed-Bold.otf");
const VALUE_FONT: &[u8] = include_bytes!("../assets/fonts/Segment7Standard.otf");
/// FontAwesome 6 Free (Solid) for icon glyphs on nav/menu keys.
const ICON_FONT: &[u8] = include_bytes!("../assets/fonts/FontAwesome6-Solid.otf");

/// Units and literals inside a value render in the label face at this fraction
/// of the value size (like the small unit annotations on real avionics).
const UNIT_SCALE: f32 = 0.49;

const WHITE: [u8; 3] = [235, 242, 247];
const MUTED: [u8; 3] = [144, 164, 180];
const CYAN: [u8; 3] = [97, 217, 248];
const AMBER: [u8; 3] = [255, 179, 77];
const GREEN_LED: [u8; 3] = [40, 200, 60];
const GREEN: [u8; 3] = [95, 250, 153];

/// Gesture cues come from the binding, never a profile styling option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cue {
    Page,
    Hold,
    LongPress,
}

/// Shared panel palette and interaction state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub label_color: [u8; 3],
    pub value_color: [u8; 3],
    pub bg_color: [u8; 3],
    pub label_size: f32,
    pub value_size: f32,
    /// Optional accent bar painted along the bottom edge of the key.
    pub accent: Option<[u8; 3]>,
    /// Draw a raised rim around button faces.
    pub border: bool,
    pub cue: Option<Cue>,
    /// An unbound label-only key marks the current tab.
    pub pressable: bool,
    pub pressed: bool,
    /// Tuning-field highlight on the value: the selected digit group (integer
    /// or fraction part around the decimal point) gets an amber underline
    /// bar, PFD-style — the digits themselves keep their normal color.
    pub hl: Option<HlField>,
}

/// Which digit group of a value is the selected tuning field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HlField {
    Int,
    Frac,
}

impl Default for Style {
    fn default() -> Self {
        Style {
            label_color: WHITE,
            value_color: AMBER,
            bg_color: [3, 4, 6],
            label_size: 16.0,
            value_size: 36.0,
            accent: None,
            border: true,
            cue: None,
            pressable: true,
            pressed: false,
            hl: None,
        }
    }
}

/// The mirror uses dots. On the side strip these become FINE and COARSE.
pub const STEP_FINE: &str = "\u{b7}";
pub const STEP_COARSE: &str = "\u{25cf}";

/// EIS band colors for bar gauges: green normal, amber low, red critical,
/// gray when the sim has no data yet.
pub const BAND_GREEN: [u8; 3] = [70, 200, 80];
pub const BAND_AMBER: [u8; 3] = [235, 175, 40];
pub const BAND_RED: [u8; 3] = [225, 60, 50];
pub const BAND_GRAY: [u8; 3] = [120, 125, 135];

/// One vertical tank in a `bar_key` gauge.
#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    /// Small gray letter above the bar (e.g. `L`/`R`).
    pub tag: Option<char>,
    /// Fill fraction, 0..=1 (clamped).
    pub frac: f32,
    /// Numeric readout under the bar.
    pub text: String,
    /// Fill and readout color — the caller picks the green/amber/red band.
    pub color: [u8; 3],
}

pub struct Renderer {
    text: Font,
    narrow: Font,
    digits: Font,
    icons: Font,
}

impl Renderer {
    pub fn new() -> Result<Renderer, String> {
        let opts = fontdue::FontSettings::default();
        Ok(Renderer {
            text: Font::from_bytes(TEXT_FONT, opts).map_err(|e| e.to_string())?,
            narrow: Font::from_bytes(NARROW_FONT, opts).map_err(|e| e.to_string())?,
            digits: Font::from_bytes(VALUE_FONT, opts).map_err(|e| e.to_string())?,
            icons: Font::from_bytes(ICON_FONT, opts).map_err(|e| e.to_string())?,
        })
    }

    /// A readout sits behind a recessed black window. Button faces have
    /// a raised rim and a separate pressed state. Leave blank cells black.
    pub fn key(&self, label: Option<&str>, value: Option<&str>, style: &Style) -> Vec<u8> {
        let mut c = face(style);
        if let Some(text) = value {
            c.fill_rect(0, 0, 90, 90, [24, 32, 40]);
            c.pill(1, 28, 89, 78, 4.0, [70, 81, 90], 0.0);
            c.pill(1, 26, 89, 76, 4.0, style.bg_color, 0.0);
            if let Some(name) = label {
                self.caption(&mut c, name, style.label_size, 20, style.label_color);
            }
            if text.starts_with(|ch: char| ch.is_ascii_alphabetic()) {
                // A named position fills the amber window as a single DIN legend.
                let size = fit(&self.narrow, text, 30.0, 78.0);
                let baseline = 50 + (size * 0.36).round() as i32;
                self.line(&mut c, &self.narrow, text, size, style.value_color, baseline);
            } else {
                self.value_line(&mut c, text, style);
            }
        } else if let Some(text) = label {
            c.keycap(style);
            let color = if style.pressable { style.label_color } else { CYAN };
            if let Some(name) = text.strip_prefix("PULL ") {
                self.caption(&mut c, "PULL", 13.0, 32, MUTED);
                self.caption(&mut c, name, 24.0, 60, color);
            } else {
                let size = if text.chars().count() == 1 { 32.0 } else { 19.0 };
                let cy = if style.cue.is_some() { 41 } else { 44 };
                self.legend(&mut c, text, size, cy, color);
            }
            if style.cue == Some(Cue::Hold) {
                self.caption(&mut c, "HOLD", 11.0, 73, MUTED);
            }
        }
        self.finish(c, style)
    }

    /// Condense long legends before wrapping. In particular keep the
    /// selector number with its name on paired MASTER 1 / MASTER 2 keys.
    fn legend(&self, c: &mut Canvas, text: &str, size: f32, cy: i32, color: [u8; 3]) {
        let mut font = &self.text;
        if fit(font, text, size, 69.0) < 16.0 {
            font = &self.narrow;
            if fit(font, text, size, 69.0) < 15.0 {
                if let Some((top, bottom)) = text.split_once(' ') {
                    self.caption(c, top, 15.0, cy - 2, color);
                    self.caption(c, bottom, 15.0, cy + 13, color);
                    return;
                }
            }
        }
        let height = fit(font, text, size, 70.0);
        self.line_at(c, font, text, height, color, cy + (height * 0.36) as i32, 45.0);
    }

    /// Fit the digits and smaller unit suffix into the same recessed window.
    fn value_line(&self, c: &mut Canvas, text: &str, style: &Style) {
        let width = |s: f32| -> f32 { text.chars().map(|ch| self.value_advance(ch, s)).sum() };
        let mut size = style.value_size;
        let w = width(size);
        if w > 79.0 {
            size *= 79.0 / w;
        }
        // Centre the segment face vertically as well as horizontally.
        let baseline = 50 + (size * 0.38).round() as i32;
        // Selected tuning field: digits before the '.' (Int) or after (Frac)
        // get an amber underline bar, so the field the encoder is driving is
        // clear without shouting over the readout itself.
        let mut past_dot = false;
        let mut hl_span: Option<(f32, f32)> = None;
        let mut pen = (c.w as f32 - width(size)) / 2.0;
        for ch in text.chars() {
            let adv = self.value_advance(ch, size);
            let in_hl = match style.hl {
                Some(HlField::Int) => !past_dot && ch != '.',
                Some(HlField::Frac) => past_dot,
                None => false,
            } && ch.is_ascii_digit();
            if in_hl {
                let (s, e) = hl_span.get_or_insert((pen, pen));
                *s = s.min(pen);
                *e = e.max(pen + adv);
            }
            if ch == '.' {
                past_dot = true;
            }
            if ch.is_ascii_digit() {
                glyph(c, &self.digits, ch, size, pen, baseline, style.value_color);
            } else if matches!(ch, '.' | ':' | '-') {
                // Center the ink in the tightened cell, ignoring font bearings.
                let m = self.digits.metrics(ch, size);
                let at = pen + (adv - m.width as f32) / 2.0 - m.xmin as f32;
                glyph(c, &self.digits, ch, size, at, baseline, style.value_color);
            } else {
                glyph(c, &self.text, ch, UNIT_SCALE * size, pen, baseline, style.label_color);
            }
            pen += adv;
        }
        if let Some((s, e)) = hl_span {
            let y = (baseline + 5).max(0) as usize;
            let (x0, x1) = (s.max(0.0) as usize, (e as usize).min(c.w));
            if y + 3 <= c.h && x0 < x1 {
                c.pill(x0, y, x1, y + 3, 1.5, BAND_AMBER, 0.0);
            }
        }
    }

    /// Pen advance for one value character: digits get the same width,
    /// point/colon a fraction of one, units their natural label-face width.
    fn value_advance(&self, ch: char, size: f32) -> f32 {
        if matches!(ch, '.' | ':') {
            self.digits.metrics('8', size).advance_width * 0.45
        } else if ch == '-' {
            self.digits.metrics('8', size).advance_width * 0.72
        } else if ch.is_ascii_digit() {
            self.digits.metrics('8', size).advance_width
        } else {
            self.text.metrics(ch, UNIT_SCALE * size).advance_width
        }
    }

    /// Standby is the tunable line. The active frequency never carries
    /// the underline. DIN Condensed keeps all six COM digits readable.
    pub fn radio_key(&self, standby: Option<&str>, active: Option<&str>, style: &Style) -> Vec<u8> {
        let mut c = face(style);
        c.pill(1, 3, 89, 87, 5.0, [16, 22, 29], 0.0);
        let stby = standby.unwrap_or("---");
        let size = fit(&self.narrow, stby, 27.0, 82.0);
        self.line_at(&mut c, &self.narrow, stby, size, style.value_color, 33, 45.0);
        if let (Some(field), Some((int, frac))) = (style.hl, stby.split_once('.')) {
            let width = |s: &str| text_width(&self.narrow, s, size);
            let left = (90.0 - width(stby)) / 2.0;
            let right = 90.0 - left;
            let (x0, x1) = match field {
                HlField::Int => (left, left + width(int)),
                HlField::Frac => (right - width(frac), right),
            };
            c.fill_rect(x0.round() as usize, 39, x1.round() as usize, 41, AMBER);
        }
        self.line(&mut c, &self.icons, "\u{f338}", 10.0, MUTED, 51);
        self.line(&mut c, &self.narrow, active.unwrap_or("---"), 27.0, GREEN, 74);
        c.to_rgb565_le()
    }

    pub fn icon_key(&self, glyph: char, label: Option<&str>, style: &Style) -> Vec<u8> {
        if self.icons.lookup_glyph_index(glyph) == 0 {
            return self.key(label, None, style);
        }
        let mut c = face(style);
        c.keycap(style);
        let (size, y) = if label.is_some() { (24.0, 43) } else { (32.0, 55) };
        self.line_at(&mut c, &self.icons, &glyph.to_string(), size, style.label_color, y, 45.0);
        if let Some(text) = label {
            self.caption(&mut c, text, 15.0, 67, style.label_color);
        }
        self.finish(c, style)
    }

    /// The same master lenses and voice controls are used across aircraft.
    /// Keep the lens neutral until its bound dataref actually lights it.
    pub fn annunciator(&self, label: &str, lit: bool, color: [u8; 3], style: &Style) -> Vec<u8> {
        let mut c = face(style);
        if matches!(label, "MASTER WARN" | "MASTER CAUT") {
            let ink = if lit { color } else { [107, 119, 128] };
            c.pill(5, 10, 85, 80, 4.0, [48, 51, 55], 0.0);
            c.pill(7, 12, 83, 78, 3.0, [10, 12, 14], 0.0);
            self.caption(&mut c, "MASTER", 14.0, 39, ink);
            self.caption(&mut c, &label[7..], 22.0, 61, ink);
            if lit {
                c.pill(20, 18, 70, 22, 1.0, color, 3.0);
            }
        } else if style.cue == Some(Cue::Hold) && matches!(label, "PTT COP" | "PTT ATC") {
            let (symbol, name) = if label == "PTT COP" {
                ("\u{f590}", "CREW") // headset
            } else {
                ("\u{f519}", "ATC") // radio tower
            };
            c.keycap(style);
            let ink = if lit { color } else { style.label_color };
            self.line_at(&mut c, &self.icons, symbol, 23.0, ink, 43, 45.0);
            self.caption(&mut c, name, 16.0, 66, style.label_color);
            if lit {
                c.pill(24, 12, 66, 16, 1.0, color, 3.0);
            }
        } else {
            c.keycap(style);
            c.pill(15, 15, 75, 38, 2.0, [9, 12, 14], 0.0);
            let lens = match (lit, color) {
                (false, _) => [30, 35, 38],
                (true, GREEN_LED) => GREEN,
                (true, rgb) => rgb,
            };
            for y in [19, 24, 29] {
                c.pill(21, y, 69, y + 4, 0.5, lens, if lit { 2.0 } else { 0.0 });
            }
            self.legend(&mut c, label, 20.0, 57, style.label_color);
        }
        self.finish(c, style)
    }

    /// Render a 90x90 bar-gauge key: one or two vertical tanks with a small
    /// tag letter above each and a numeric readout beneath — the Perspective
    /// Fuel Qty / TKS boxes shrunk to a tile. The caller picks each fill color
    /// (the green/amber/red band), and the readout renders in the same color
    /// so the EIS color language carries through.
    pub fn bar_key(&self, label: Option<&str>, bars: &[Bar], style: &Style) -> Vec<u8> {
        let mut c = face(style);
        // Tag row tucks under the label; without a label the bars grow taller.
        let (tag_base, y0) = if let Some(text) = label {
            self.line(&mut c, &self.text, text, 12.0, style.label_color, 14);
            (29, 33usize)
        } else {
            (16, 20usize)
        };
        // Content stops well short of the tile bottom: the device bezel
        // shades the screen's bottom edge at a normal viewing angle.
        let y1 = 59usize;
        const BW: usize = 16;
        for (i, bar) in bars.iter().enumerate() {
            let cx = match bars.len() {
                1 => 45.0f32,
                _ => 27.0 + 36.0 * i as f32,
            };
            if let Some(tag) = bar.tag {
                self.line_at(&mut c, &self.text, &tag.to_string(), 11.0, [130, 135, 145], tag_base, cx);
            }
            // Track: a lighter outline pill with a darker well inset 1px.
            let (x0, x1) = (cx as usize - BW / 2, cx as usize + BW / 2);
            c.pill(x0, y0, x1, y1, 3.0, mix(style.bg_color, [255, 255, 255], 0.18), 0.0);
            c.pill(x0 + 1, y0 + 1, x1 - 1, y1 - 1, 2.5, mix(style.bg_color, [255, 255, 255], 0.04), 0.0);
            let frac = bar.frac.clamp(0.0, 1.0);
            let h = (frac * (y1 - y0 - 2) as f32).round() as usize;
            if h > 0 {
                c.pill(x0 + 1, y1 - 1 - h, x1 - 1, y1 - 1, 2.0, bar.color, 0.0);
            }
            // Quarter ticks over track and fill alike, like the box's scale.
            for q in [0.25f32, 0.5, 0.75] {
                let y = y1 - 1 - (q * (y1 - y0 - 2) as f32) as usize;
                c.fill_rect(x0 + 3, y, x1 - 3, y + 1, mix(style.bg_color, [255, 255, 255], 0.30));
            }
            let size = fit(&self.narrow, &bar.text, 16.0, 34.0);
            self.line_at(&mut c, &self.narrow, &bar.text, size, bar.color, 76, cx);
        }
        self.finish(c, style)
    }

    /// Keep the edge marks clear of the windows and of the key legends.
    fn finish(&self, mut c: Canvas, style: &Style) -> Vec<u8> {
        match style.cue {
            Some(Cue::LongPress) => {
                for x in [38, 44, 50] {
                    c.fill_rect(x, 76, x + 3, 78, MUTED);
                }
            }
            Some(Cue::Page) if style.accent.is_none() => {
                c.fill_rect(37, 80, 53, 81, [65, 80, 90]);
            }
            _ => {}
        }
        if let Some(rgb) = style.accent {
            c.fill_rect(34, 80, 56, 82, rgb);
        }
        c.to_rgb565_le()
    }

    pub fn side_strip(&self, cells: &[Option<(String, String)>; 3], style: &Style) -> Vec<u8> {
        let mut c = Canvas::new(SIDE_W as usize, SIDE_H as usize, [15, 21, 27]);
        for (i, cell) in cells.iter().enumerate() {
            let base = i * KEY_SIZE as usize;
            if i > 0 {
                c.fill_rect(9, base, 51, base + 1, [48, 56, 64]);
            }
            let Some((label, value)) = cell else { continue };
            let y = if value.is_empty() { 49 } else { 31 };
            self.line(&mut c, &self.text, label, 14.0, [181, 196, 211], base as i32 + y);
            let text = match value.as_str() {
                STEP_FINE => "FINE",
                STEP_COARSE => "COARSE",
                s => s,
            };
            self.line(&mut c, &self.narrow, text, 25.0, style.value_color, base as i32 + 59);
        }
        c.to_rgb565_le()
    }

    fn caption(&self, c: &mut Canvas, text: &str, size: f32, y: i32, color: [u8; 3]) {
        self.line(c, &self.text, text, size, color, y);
    }

    /// Draw one horizontally-centered line of text with its baseline at `baseline`,
    /// shrinking the size if the text would otherwise overflow the tile width.
    /// The margin keeps shrunk text clear of the border and rounded corners.
    fn line(&self, c: &mut Canvas, font: &Font, text: &str, size: f32, color: [u8; 3], baseline: i32) {
        let cx = c.w as f32 / 2.0;
        self.line_at(c, font, text, size, color, baseline, cx);
    }

    /// `line` centered on `cx` instead of the tile.
    #[allow(clippy::too_many_arguments)]
    fn line_at(&self, c: &mut Canvas, font: &Font, text: &str, size: f32, color: [u8; 3], baseline: i32, cx: f32) {
        let size = fit(font, text, size, c.w as f32 - 8.0);
        let mut pen = (cx - text_width(font, text, size) / 2.0).max(0.0);
        for ch in text.chars() {
            glyph(c, font, ch, size, pen, baseline, color);
            pen += font.metrics(ch, size).advance_width;
        }
    }
}

/// Rasterize one glyph with the pen (advance origin) at `pen`.
fn glyph(c: &mut Canvas, font: &Font, ch: char, size: f32, pen: f32, baseline: i32, color: [u8; 3]) {
    let (m, bitmap) = font.rasterize(ch, size);
    let gx = (pen + m.xmin as f32).round() as i32;
    let gy = baseline - m.ymin - m.height as i32;
    c.blit(&bitmap, m.width, m.height, gx, gy, color);
}

/// A small RGB888 drawing surface.
struct Canvas {
    w: usize,
    h: usize,
    px: Vec<[u8; 3]>,
}

impl Canvas {
    fn new(w: usize, h: usize, bg: [u8; 3]) -> Canvas {
        Canvas { w, h, px: vec![bg; w * h] }
    }

    /// Alpha-blend a fontdue coverage bitmap toward `color` at (x, y).
    fn blit(&mut self, cov: &[u8], cw: usize, ch: usize, x: i32, y: i32, color: [u8; 3]) {
        for row in 0..ch {
            let py = y + row as i32;
            if py < 0 || py as usize >= self.h {
                continue;
            }
            for col in 0..cw {
                let px = x + col as i32;
                if px < 0 || px as usize >= self.w {
                    continue;
                }
                let a = cov[row * cw + col] as u16;
                if a == 0 {
                    continue;
                }
                let dst = &mut self.px[py as usize * self.w + px as usize];
                for ch in 0..3 {
                    let src = color[ch] as u16;
                    let bg = dst[ch] as u16;
                    dst[ch] = ((src * a + bg * (255 - a)) / 255) as u8;
                }
            }
        }
    }

    /// Fill the half-open rect [x0,x1) x [y0,y1) with a solid color (clamped).
    fn fill_rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, color: [u8; 3]) {
        for y in y0..y1.min(self.h) {
            for x in x0..x1.min(self.w) {
                self.px[y * self.w + x] = color;
            }
        }
    }

    /// The narrow highlight at the top and a recessed lower edge give
    /// controls a common shape without outlining every pixel of the grid.
    fn keycap(&mut self, style: &Style) {
        if style.border && !style.pressed {
            self.pill(4, 4, 86, 85, 7.0, [76, 83, 89], 0.0);
            self.pill(4, 6, 86, 86, 7.0, [18, 21, 23], 0.0);
            self.pill(5, 5, 85, 82, 6.0, [39, 45, 52], 0.0);
            self.pill(7, 7, 83, 81, 5.0, [28, 32, 38], 0.0);
        }
        let face = if style.pressed { [13, 18, 22] } else { [32, 36, 40] };
        self.pill(8, 8, 82, 80, 5.0, face, 0.0);
    }

    /// Fill a rounded rect (radius `r`) over [x0,x1) x [y0,y1) with antialiased
    /// edges; when `glow` > 0 it blooms softly into the surrounding pixels.
    #[allow(clippy::too_many_arguments)]
    fn pill(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, r: f32, color: [u8; 3], glow: f32) {
        let (bw, bh) = ((x1 - x0) as f32, (y1 - y0) as f32);
        let pad = glow.ceil() as i32;
        for y in y0 as i32 - pad..y1 as i32 + pad {
            if y < 0 || y as usize >= self.h {
                continue;
            }
            for x in x0 as i32 - pad..x1 as i32 + pad {
                if x < 0 || x as usize >= self.w {
                    continue;
                }
                let d = sd_round_rect(
                    x as f32 - x0 as f32 + 0.5,
                    y as f32 - y0 as f32 + 0.5,
                    bw,
                    bh,
                    r,
                );
                let a = if d <= 0.0 {
                    (-d).min(1.0) // solid bar with a 1px antialiased edge
                } else if glow > 0.0 {
                    let t = 1.0 - (d / glow).min(1.0);
                    t * t * 0.6 // quadratic falloff bloom
                } else {
                    0.0
                };
                if a > 0.0 {
                    let px = &mut self.px[y as usize * self.w + x as usize];
                    *px = mix(*px, color, a);
                }
            }
        }
    }

    /// Pack to RGB565 little-endian (RRRRR GGGGGG BBBBB), 2 bytes per pixel.
    /// Ordered 4x4 Bayer dither keeps soft light edges smooth at 5/6 bits.
    fn to_rgb565_le(&self) -> Vec<u8> {
        const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
        let mut out = Vec::with_capacity(self.px.len() * 2);
        for (i, &[r, g, b]) in self.px.iter().enumerate() {
            let t = BAYER[(i / self.w) & 3][(i % self.w) & 3] as u16;
            let d = |v: u8, step: u16| (v as u16 + t * step / 16).min(255);
            let v = ((d(r, 8) & 0xF8) << 8) | ((d(g, 4) & 0xFC) << 3) | (d(b, 8) >> 3);
            out.push(v as u8);
            out.push((v >> 8) as u8);
        }
        out
    }
}

/// Parse `#rgb`, `#rrggbb`, or a small set of named colors.
pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            6 => Some([hex2(hex, 0)?, hex2(hex, 2)?, hex2(hex, 4)?]),
            3 => {
                let d = |i| u8::from_str_radix(&hex[i..i + 1], 16).ok().map(|v| v * 17);
                Some([d(0)?, d(1)?, d(2)?])
            }
            _ => None,
        };
    }
    Some(match s.to_ascii_lowercase().as_str() {
        "black" => [0, 0, 0],
        "white" => [255, 255, 255],
        "red" => [220, 40, 40],
        "green" => GREEN_LED,
        "blue" => [40, 90, 220],
        "yellow" => [230, 210, 40],
        "orange" => [240, 150, 30],
        "cyan" => [40, 200, 220],
        "deepskyblue" | "skyblue" => [0, 191, 255],
        "gray" | "grey" => [128, 128, 128],
        _ => return None,
    })
}

fn hex2(hex: &str, i: usize) -> Option<u8> {
    u8::from_str_radix(&hex[i..i + 2], 16).ok()
}

/// Resolve an icon name (or a raw hex codepoint like `"f085"`) to a glyph.
/// Names map to the same FontAwesome codepoints cockpitdecks uses.
pub fn icon_glyph(name: &str) -> Option<char> {
    let cp = match name {
        "pfi" | "gauge" => 0xf3fd,
        "switches" | "toggle" => 0xf204,
        "icing" | "snowflake" => 0xf2dc,
        "weather" | "cloud" => 0xf0c2,
        "autopilot" | "ap" => 0xe22d,
        "gcu" | "chip" => 0xf2db,
        "radio" => 0xe585,
        "engine" | "gears" => 0xf085,
        "views" | "camera" => 0xf030,
        "transponder" | "xpdr" => 0xf8d7,
        "fms" | "map" => 0xf279,
        hex => u32::from_str_radix(hex.trim_start_matches("u"), 16).ok()?,
    };
    char::from_u32(cp)
}

fn text_width(font: &Font, text: &str, size: f32) -> f32 {
    text.chars().map(|ch| font.metrics(ch, size).advance_width).sum()
}

/// Shrink `size` until `text` set in `font` fits within `avail` pixels.
fn fit(font: &Font, text: &str, size: f32, avail: f32) -> f32 {
    let w = text_width(font, text, size);
    if w > avail && w > 0.0 {
        size * avail / w
    } else {
        size
    }
}

/// Linear blend from `a` (t = 0) to `b` (t = 1).
fn mix(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let mut out = [0u8; 3];
    for ch in 0..3 {
        out[ch] = (a[ch] as f32 + (b[ch] as f32 - a[ch] as f32) * t) as u8;
    }
    out
}

/// Signed distance from point (x, y) to a w x h rounded rect at the origin.
/// Negative inside; used for corner carving, borders, and the LED bar.
fn sd_round_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let qx = (x - w / 2.0).abs() - (w / 2.0 - r);
    let qy = (y - h / 2.0).abs() - (h / 2.0 - r);
    let (ox, oy) = (qx.max(0.0), qy.max(0.0));
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

fn face(style: &Style) -> Canvas {
    Canvas::new(KEY_SIZE as usize, KEY_SIZE as usize, style.bg_color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_parsing() {
        assert_eq!(parse_color("#00ff00"), Some([0, 255, 0]));
        assert_eq!(parse_color("#0f0"), Some([0, 255, 0]));
        assert_eq!(parse_color("red"), Some([220, 40, 40]));
        assert_eq!(parse_color("nonsense"), None);
    }

    #[test]
    fn key_buffer_has_correct_size() {
        let r = Renderer::new().unwrap();
        let buf = r.key(Some("GEN"), Some("123"), &Style::default());
        assert_eq!(buf.len(), 90 * 90 * 2);
    }

    #[test]
    fn unlit_lenses_are_neutral_and_gestures_are_distinct() {
        let r = Renderer::new().unwrap();
        let lamp = |lit, color, cue| {
            r.annunciator("AP1", lit, color, &Style { cue, ..Style::default() })
        };
        let off = lamp(false, BAND_GREEN, None);
        assert_eq!(off, lamp(false, BAND_RED, None));
        assert_ne!(off, lamp(true, BAND_GREEN, None));
        let page = lamp(false, BAND_GREEN, Some(Cue::Page));
        let long = lamp(false, BAND_GREEN, Some(Cue::LongPress));
        assert_ne!(off, page);
        assert_ne!(off, long);
        assert_ne!(page, long);
    }

    #[test]
    fn voice_keys_show_different_icons_and_follow_the_live_lamp() {
        let r = Renderer::new().unwrap();
        let style = Style { cue: Some(Cue::Hold), ..Style::default() };
        let crew = r.annunciator("PTT COP", false, CYAN, &style);
        let atc = r.annunciator("PTT ATC", false, AMBER, &style);
        let tx = r.annunciator("PTT COP", true, CYAN, &style);
        // The headset boom extends just below the middle of the key.
        let caption = 50 * KEY_SIZE as usize * 2;
        assert!(crew[..caption] != atc[..caption], "voice icons must differ");
        assert!(crew[..caption] != tx[..caption], "PTT must light on transmit");
        assert!(crew[caption..] == tx[caption..], "keep the caption stable");
    }

    #[test]
    fn master_lenses_are_dark_until_triggered() {
        let r = Renderer::new().unwrap();
        for (name, color) in [("MASTER WARN", BAND_RED), ("MASTER CAUT", BAND_AMBER)] {
            let lamp = |lit, rgb| r.annunciator(name, lit, rgb, &Style::default());
            assert_eq!(lamp(false, color), lamp(false, WHITE));
            assert_ne!(lamp(false, color), lamp(true, color));
        }
    }

    #[test]
    fn radio_selection_changes_only_standby() {
        let r = Renderer::new().unwrap();
        let radio = |field| {
            let style = Style { hl: Some(field), ..Style::default() };
            r.radio_key(Some("119.225"), Some("121.700"), &style)
        };
        let fine = radio(HlField::Frac);
        let coarse = radio(HlField::Int);
        let half = fine.len() / 2;
        assert_ne!(fine[..half], coarse[..half]);
        assert_eq!(fine[half..], coarse[half..]);
    }

    #[test]
    fn bar_key_has_correct_size() {
        let r = Renderer::new().unwrap();
        let bars = [
            Bar { tag: Some('L'), frac: 0.5, text: "24.1".into(), color: BAND_GREEN },
            Bar { tag: Some('R'), frac: 1.2, text: "55".into(), color: BAND_RED }, // frac clamps
        ];
        let buf = r.bar_key(Some("FUEL GAL"), &bars, &Style::default());
        assert_eq!(buf.len(), 90 * 90 * 2);
    }

    #[test]
    fn side_strip_has_correct_size() {
        let r = Renderer::new().unwrap();
        let cells = [
            Some(("THR".into(), "80%".into())),
            None,
            Some(("HDG".into(), "270".into())),
        ];
        let buf = r.side_strip(&cells, &Style::default());
        assert_eq!(buf.len(), 60 * 270 * 2);
    }

    #[test]
    fn icon_glyph_resolves_names_and_hex() {
        assert_eq!(icon_glyph("engine"), Some('\u{f085}'));
        assert_eq!(icon_glyph("f085"), Some('\u{f085}'));
        assert_eq!(icon_glyph("uf085"), Some('\u{f085}'));
        assert_eq!(icon_glyph("not-a-glyph"), None);
    }

    #[test]
    fn icon_key_size_and_fallback() {
        let r = Renderer::new().unwrap();
        let style = Style::default();
        // A present glyph renders an icon; correct buffer size.
        let icon = r.icon_key('\u{f085}', Some("ENG"), &style);
        assert_eq!(icon.len(), 90 * 90 * 2);
        // A missing glyph falls back to the text key (still valid output).
        let missing = r.icon_key('\u{1}', Some("ENG"), &style);
        assert_eq!(missing, r.key(Some("ENG"), None, &style));
    }

    #[test]
    fn text_actually_draws_pixels() {
        // A labelled key must differ from a blank one of the same background.
        let r = Renderer::new().unwrap();
        let style = Style::default();
        let blank = r.key(None, None, &style);
        let text = r.key(Some("ABC"), None, &style);
        assert_ne!(blank, text, "rendering text should change the buffer");
    }
}
