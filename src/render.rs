//! Rendering: compose key (90x90) and side-strip (60x270) images and pack them
//! into the device's native RGB565 little-endian format.
//!
//! Deliberately tiny: an in-house RGB888 canvas plus `fontdue` for glyphs. No
//! shape/path library — a cell is a background fill plus one or two text lines.
//!
//! The look is a rustdecks theme, not a per-aircraft one: labels in B612
//! (designed for cockpit displays), every value readout on the 7-segment face
//! with faint ghost segments, like an LCD. Profiles don't pick fonts.

use fontdue::Font;

use crate::device::{KEY_SIZE, SIDE_H, SIDE_W};

/// B612 (SIL OFL) for labels; Segment7 (SIL OFL) for value readouts.
const LABEL_FONT: &[u8] = include_bytes!("../assets/fonts/B612-Regular.ttf");
const VALUE_FONT: &[u8] = include_bytes!("../assets/fonts/Segment7Standard.otf");
/// FontAwesome 6 Free (Solid) for icon glyphs on nav/menu keys.
const ICON_FONT: &[u8] = include_bytes!("../assets/fonts/FontAwesome6-Solid.otf");

/// Units and literals inside a value render in the label face at this fraction
/// of the value size (like the small unit annotations on real avionics).
const UNIT_SCALE: f32 = 0.62;

/// Tile frame and accent-bar geometry, shared by every key. The accent runs
/// along the bottom edge, which the bezel half-shades at a normal viewing
/// angle — thick enough that a clear band still peeks out above the shade.
const FRAME_COLOR: [u8; 3] = [70, 73, 84];
const ACCENT_H: usize = 9;
/// Corner radius for key tiles (matches the Loupedeck's own rounded look).
const CORNER_R: f32 = 12.0;

/// Visual style for a rendered cell. Cockpit defaults: gold label, cyan value,
/// near-black background.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    pub label_color: [u8; 3],
    pub value_color: [u8; 3],
    pub bg_color: [u8; 3],
    pub label_size: f32,
    pub value_size: f32,
    /// Optional accent bar painted along the bottom edge of the key.
    pub accent: Option<[u8; 3]>,
    /// Draw a 1px frame around the tile.
    pub border: bool,
    /// Whether a label-only key has an action behind it: pressable keys render
    /// as a raised button plate, inert ones (e.g. the current tab of a page
    /// cluster) as the same button latched in.
    pub pressable: bool,
    /// Finger currently on the key: a pressable button renders latched while
    /// held, so it visibly sinks and pops back up on release.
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
            label_color: [228, 190, 70],
            value_color: [120, 210, 235],
            bg_color: [22, 22, 26],
            label_size: 15.0,
            value_size: 27.0,
            accent: None,
            border: true,
            pressable: true,
            pressed: false,
            hl: None,
        }
    }
}

/// Side-cell tuning-step markers: a small dot for fine, a bigger filled
/// circle for coarse. The strip renderer gives them their own size and color.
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
    /// Seven-seg readout under the bar.
    pub text: String,
    /// Fill and readout color — the caller picks the green/amber/red band.
    pub color: [u8; 3],
}

pub struct Renderer {
    label: Font,
    value: Font,
    icons: Font,
}

impl Renderer {
    pub fn new() -> Result<Renderer, String> {
        let opts = fontdue::FontSettings::default();
        Ok(Renderer {
            label: Font::from_bytes(LABEL_FONT, opts).map_err(|e| e.to_string())?,
            value: Font::from_bytes(VALUE_FONT, opts).map_err(|e| e.to_string())?,
            icons: Font::from_bytes(ICON_FONT, opts).map_err(|e| e.to_string())?,
        })
    }

    /// Render one 90x90 center key: optional accent bar, label near the top,
    /// value in the middle on the segment face, framed.
    pub fn key(&self, label: Option<&str>, value: Option<&str>, style: &Style) -> Vec<u8> {
        let mut c = Canvas::new(KEY_SIZE as usize, KEY_SIZE as usize, style.bg_color);
        tile_gradient(&mut c, style.bg_color, 0, KEY_SIZE as usize);
        if let (Some(text), None) = (label, value) {
            // Button: an accent tints the plate (no top bar on buttons), tying
            // a tab to its page cluster's color without shouting.
            let tint = |base: [u8; 3]| match style.accent {
                Some(a) => mix(base, a, 0.14),
                None => base,
            };
            let (x0, y0, y1) = (10usize, 22usize, 72usize);
            let avail = (KEY_SIZE as usize - 2 * x0) as f32 - 14.0;
            let size = fit(&self.label, text, style.label_size + 2.0, avail);
            let baseline = (y0 + y1) as i32 / 2 + 6;
            if style.pressable && !style.pressed {
                // A tall, convex, shadowed plate: reads as a physical button.
                let shadow = mix(style.bg_color, [0, 0, 0], 0.55);
                let plate = tint(mix(style.bg_color, [255, 255, 255], 0.17));
                c.pill(x0, y0 + 4, KEY_SIZE as usize - x0, y1 + 4, 11.0, shadow, 0.0);
                c.pill(x0, y0, KEY_SIZE as usize - x0, y1, 11.0, plate, 0.0);
                // Top glint, so the face looks domed rather than flat.
                let glint = mix(plate, [255, 255, 255], 0.30);
                c.pill(x0 + 5, y0 + 3, KEY_SIZE as usize - x0 - 5, y0 + 7, 2.0, glint, 0.0);
                self.line(&mut c, &self.label, text, size, [222, 227, 235], baseline);
            } else {
                // Latched in — sunk to where the shadow was, no shadow, darker
                // face, an inset shade along the top edge. Two ways here: a
                // finger holding the button down (white text), or the current
                // tab of a page cluster (gold label, nothing to press).
                let plate = tint(mix(style.bg_color, [255, 255, 255], 0.08));
                let inset = mix(style.bg_color, [0, 0, 0], 0.5);
                let fg = if style.pressable { [222, 227, 235] } else { style.label_color };
                c.pill(x0, y0 + 4, KEY_SIZE as usize - x0, y1 + 4, 11.0, plate, 0.0);
                c.pill(x0 + 5, y0 + 7, KEY_SIZE as usize - x0 - 5, y0 + 11, 2.0, inset, 0.0);
                self.line(&mut c, &self.label, text, size, fg, baseline + 4);
            }
            return self.finish(c, style);
        }
        self.accent(&mut c, style);
        if let Some(text) = label {
            self.line(&mut c, &self.label, text, style.label_size, style.label_color, 18);
        }
        if let Some(text) = value {
            self.value_line(&mut c, text, style.value_size, style, 63);
        }
        self.finish(c, style)
    }

    /// Draw a value readout like an LCD: digits sit in segment-face cells over
    /// faint ghost `8`s, the point/colon gets a tight cell (a full digit cell
    /// reads as a gap), and anything that isn't part of the number — units like
    /// `%` or `ft`, literals like `ON` — sets smaller in the label face.
    fn value_line(&self, c: &mut Canvas, text: &str, size: f32, style: &Style, baseline: i32) {
        let cx = c.w as f32 / 2.0;
        let avail = c.w as f32 - 12.0;
        self.value_line_at(c, text, size, style, baseline, cx, avail);
    }

    /// `value_line` centered on `cx` instead of the tile: bar-gauge readouts
    /// sit under their own bar, not the tile's midline.
    #[allow(clippy::too_many_arguments)]
    fn value_line_at(
        &self,
        c: &mut Canvas,
        text: &str,
        size: f32,
        style: &Style,
        baseline: i32,
        cx: f32,
        avail: f32,
    ) {
        let width = |s: f32| -> f32 { text.chars().map(|ch| self.value_advance(ch, s)).sum() };
        let mut size = size;
        let w = width(size);
        if w > avail && w > 0.0 {
            size *= avail / w;
        }
        let faint = mix(style.bg_color, style.value_color, 0.09);
        // Below ~20px the segment strokes thin to sub-pixel and wash out on the
        // physical panel, so small sizes double-strike 1px apart to stay bold.
        let seg = |c: &mut Canvas, ch: char, at: f32, color: [u8; 3]| {
            glyph(c, &self.value, ch, size, at, baseline, color);
            if size < 20.0 {
                glyph(c, &self.value, ch, size, at + 1.0, baseline, color);
            }
        };
        // Selected tuning field: digits before the '.' (Int) or after (Frac)
        // get an amber underline bar, so the field the encoder is driving is
        // clear without shouting over the readout itself.
        let mut past_dot = false;
        let mut hl_span: Option<(f32, f32)> = None;
        let mut pen = (cx - width(size) / 2.0).max(0.0);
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
                seg(c, '8', pen, faint);
                seg(c, ch, pen, style.value_color);
            } else if matches!(ch, '.' | ':' | '-') {
                // Center the ink in the tightened cell, ignoring font bearings.
                let m = self.value.metrics(ch, size);
                let at = pen + (adv - m.width as f32) / 2.0 - m.xmin as f32;
                seg(c, ch, at, style.value_color);
            } else {
                glyph(c, &self.label, ch, UNIT_SCALE * size, pen, baseline, style.value_color);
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

    /// Pen advance for one value character: digits get the full LCD digit cell,
    /// point/colon a fraction of one, units their natural label-face width.
    fn value_advance(&self, ch: char, size: f32) -> f32 {
        if matches!(ch, '.' | ':') {
            self.value.metrics('8', size).advance_width * 0.45
        } else if ch.is_ascii_digit() || ch == '-' {
            self.value.metrics('8', size).advance_width
        } else {
            self.label.metrics(ch, UNIT_SCALE * size).advance_width
        }
    }

    /// Render a 90x90 icon key: a large centered glyph with an optional small
    /// label beneath. Falls back to a plain text key if the font lacks the glyph.
    /// A radio tile: standby frequency on top (white — the line the knob
    /// tunes, carrying the field highlight) and active below (green). No
    /// label — the tile sits directly beside its knob, whose side cell names
    /// the radio.
    pub fn radio_key(&self, standby: Option<&str>, active: Option<&str>, style: &Style) -> Vec<u8> {
        let mut c = Canvas::new(KEY_SIZE as usize, KEY_SIZE as usize, style.bg_color);
        tile_gradient(&mut c, style.bg_color, 0, KEY_SIZE as usize);
        self.accent(&mut c, style);
        let mut stby_style = *style;
        stby_style.value_color = [235, 235, 240];
        self.value_line(&mut c, standby.unwrap_or("---"), 22.0, &stby_style, 30);
        // Swap hint on its own middle row: tapping the tile trades the lines.
        self.line(&mut c, &self.icons, "\u{f338}", 13.0, BAND_GRAY, 55);
        let mut act_style = *style;
        act_style.value_color = [70, 215, 90];
        act_style.hl = None;
        self.value_line(&mut c, active.unwrap_or("---"), 22.0, &act_style, 76);
        self.finish(c, style)
    }

    pub fn icon_key(&self, glyph: char, label: Option<&str>, style: &Style) -> Vec<u8> {
        if self.icons.lookup_glyph_index(glyph) == 0 {
            return self.key(label, None, style); // missing glyph -> show the label
        }
        let mut c = Canvas::new(KEY_SIZE as usize, KEY_SIZE as usize, style.bg_color);
        tile_gradient(&mut c, style.bg_color, 0, KEY_SIZE as usize);
        self.accent(&mut c, style);
        let icon_baseline = if label.is_some() { 50 } else { 58 };
        self.line(&mut c, &self.icons, &glyph.to_string(), 46.0, [216, 222, 230], icon_baseline);
        if let Some(text) = label {
            self.line(&mut c, &self.label, text, 13.0, style.label_color, 78);
        }
        self.finish(c, style)
    }

    /// Render a 90x90 annunciator key: a dark tile with a small LED bar near the
    /// top that glows `color` when `lit` (dim when not) and the label below in
    /// white. The classic cockpit indicator look, instead of a full-cell flood.
    pub fn annunciator(&self, label: &str, lit: bool, color: [u8; 3], style: &Style) -> Vec<u8> {
        let mut c = Canvas::new(KEY_SIZE as usize, KEY_SIZE as usize, [16, 16, 18]);
        tile_gradient(&mut c, [18, 18, 21], 0, KEY_SIZE as usize);
        let (bar, glow, fg) = if lit {
            (color, 12.0, [235, 235, 235])
        } else {
            (dim(color), 0.0, [120, 120, 120])
        };
        c.pill(16, 14, KEY_SIZE as usize - 16, 28, 6.4, bar, glow);
        self.line(&mut c, &self.label, label, style.label_size + 3.0, fg, 62);
        self.finish(c, style)
    }

    /// Render a 90x90 bar-gauge key: one or two vertical tanks with a small
    /// tag letter above each and a seven-seg readout beneath — the Perspective
    /// Fuel Qty / TKS boxes shrunk to a tile. The caller picks each fill color
    /// (the green/amber/red band), and the readout renders in the same color
    /// so the EIS color language carries through.
    pub fn bar_key(&self, label: Option<&str>, bars: &[Bar], style: &Style) -> Vec<u8> {
        let mut c = Canvas::new(KEY_SIZE as usize, KEY_SIZE as usize, style.bg_color);
        tile_gradient(&mut c, style.bg_color, 0, KEY_SIZE as usize);
        self.accent(&mut c, style);
        // Tag row tucks under the label; without a label the bars grow taller.
        let (tag_base, y0) = if let Some(text) = label {
            self.line(&mut c, &self.label, text, 12.0, style.label_color, 14);
            (29, 33usize)
        } else {
            (16, 20usize)
        };
        // Content stops well short of the tile bottom: the device bezel
        // shades the screen's bottom edge at a normal viewing angle.
        let y1 = 62usize;
        const BW: usize = 16;
        for (i, bar) in bars.iter().enumerate() {
            let cx = match bars.len() {
                1 => 45.0f32,
                _ => 27.0 + 36.0 * i as f32,
            };
            if let Some(tag) = bar.tag {
                self.line_at(&mut c, &self.label, &tag.to_string(), 11.0, [130, 135, 145], tag_base, cx);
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
            let readout = Style { value_color: bar.color, ..*style };
            self.value_line_at(&mut c, &bar.text, 15.0, &readout, 79, cx, 40.0);
        }
        self.finish(c, style)
    }

    /// Paint the optional accent bar along the bottom edge — the bezel shades
    /// that zone at a normal viewing angle, so it costs no content space and
    /// still reads as a color cue.
    fn accent(&self, c: &mut Canvas, style: &Style) {
        if let Some(rgb) = style.accent {
            c.fill_rect(0, c.h - ACCENT_H, c.w, c.h, rgb);
        }
    }

    /// Round the tile corners, stroke the frame (if enabled), and pack to the
    /// device format.
    fn finish(&self, mut c: Canvas, style: &Style) -> Vec<u8> {
        c.round_frame(CORNER_R, if style.border { Some(FRAME_COLOR) } else { None });
        c.to_rgb565_le()
    }

    /// Render a 60x270 side strip from up to three (label, value) cells, stacked.
    /// Cells are only 60px wide, so use smaller type than the 90px keys.
    pub fn side_strip(&self, cells: &[Option<(String, String)>; 3], style: &Style) -> Vec<u8> {
        const STRIP_LABEL: f32 = 13.0;
        // The segment face is narrower than the label face, so it can run a
        // little larger in the 60px column and still fit "121.300".
        const STRIP_VALUE: f32 = 20.0;
        let mut c = Canvas::new(SIDE_W as usize, SIDE_H as usize, style.bg_color);
        let cell_h = SIDE_H as usize / 3; // 90
        for i in 0..3 {
            // Per-cell gradient so each knob's readout reads as its own tile.
            tile_gradient(&mut c, style.bg_color, i * cell_h, (i + 1) * cell_h);
        }
        for (i, cell) in cells.iter().enumerate() {
            let Some((label, value)) = cell else { continue };
            let base = (i * cell_h) as i32;
            self.line(&mut c, &self.label, label, STRIP_LABEL, style.label_color, base + 34);
            // Tuning-step selector: two rings side by side, ordered like the
            // digit groups on the tile — MHz left, kHz right — with an amber
            // dot in whichever the knob is driving.
            match value.as_str() {
                STEP_FINE | STEP_COARSE => {
                    let coarse = value == STEP_COARSE;
                    const D: usize = 16; // ring diameter
                    const GAP: usize = 8;
                    let y0 = i * cell_h + 50;
                    let x0 = (SIDE_W as usize - (2 * D + GAP)) / 2;
                    // Approximate the cell gradient where the rings sit, so
                    // their interiors blend into the tile face.
                    let t = (y0 + D / 2 - i * cell_h) as f32 / cell_h as f32;
                    let inner = mix(
                        mix(style.bg_color, [255, 255, 255], 0.07),
                        mix(style.bg_color, [0, 0, 0], 0.35),
                        t,
                    );
                    for (j, x) in [x0, x0 + D + GAP].into_iter().enumerate() {
                        c.pill(x, y0, x + D, y0 + D, D as f32 / 2.0, [110, 112, 120], 0.0);
                        c.pill(x + 2, y0 + 2, x + D - 2, y0 + D - 2, (D - 4) as f32 / 2.0, inner, 0.0);
                        // Left ring = MHz (coarse), right = kHz (fine).
                        if (j == 0) == coarse {
                            c.pill(x + 5, y0 + 5, x + D - 5, y0 + D - 5, (D - 10) as f32 / 2.0, BAND_AMBER, 0.0);
                        }
                    }
                }
                _ => self.value_line(&mut c, value, STRIP_VALUE, style, base + 63),
            }
        }
        for i in 1..3 {
            c.fill_rect(6, i * cell_h, SIDE_W as usize - 6, i * cell_h + 1, [52, 54, 62]);
        }
        c.round_frame(10.0, None);
        c.to_rgb565_le()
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
        let size = fit(font, text, size, c.w as f32 - 12.0);
        let glyphs: Vec<_> = text
            .chars()
            .map(|ch| (ch, font.metrics(ch, size)))
            .collect();
        let total: f32 = glyphs.iter().map(|(_, m)| m.advance_width).sum();
        let mut pen = (cx - total / 2.0).max(0.0);
        for (ch, m) in glyphs {
            let (metrics, bitmap) = font.rasterize(ch, size);
            let gx = (pen + metrics.xmin as f32).round() as i32;
            let gy = baseline - metrics.ymin - metrics.height as i32;
            c.blit(&bitmap, metrics.width, metrics.height, gx, gy, color);
            pen += m.advance_width;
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

    /// Fill rows [y0,y1) with a vertical gradient from `top` to `bottom`.
    fn vgradient(&mut self, y0: usize, y1: usize, top: [u8; 3], bottom: [u8; 3]) {
        let y1 = y1.min(self.h);
        let span = (y1 - y0).max(2) as f32 - 1.0;
        for y in y0..y1 {
            let c = mix(top, bottom, (y - y0) as f32 / span);
            for x in 0..self.w {
                self.px[y * self.w + x] = c;
            }
        }
    }

    /// Carve antialiased rounded corners (fading to the black bezel between
    /// keys) and stroke an optional ~1px border just inside the edge.
    fn round_frame(&mut self, radius: f32, border: Option<[u8; 3]>) {
        let (w, h) = (self.w as f32, self.h as f32);
        for y in 0..self.h {
            for x in 0..self.w {
                let d = sd_round_rect(x as f32 + 0.5, y as f32 + 0.5, w, h, radius);
                let px = &mut self.px[y * self.w + x];
                if let Some(fc) = border {
                    let a = 1.0 - (d + 1.0).abs(); // band centered 1px inside the edge
                    if a > 0.0 {
                        *px = mix(*px, fc, a);
                    }
                }
                if d > 0.0 {
                    let keep = (1.0 - d).max(0.0);
                    for v in px.iter_mut() {
                        *v = (*v as f32 * keep) as u8;
                    }
                }
            }
        }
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
    /// Ordered 4x4 Bayer dither: the gentle tile gradients span only a few
    /// 5/6-bit levels, so plain truncation shows as wide horizontal bands.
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
        "green" => [40, 200, 60],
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

/// Darken a color to roughly an unlit-annunciator shade.
fn dim(c: [u8; 3]) -> [u8; 3] {
    [
        (c[0] as f32 * 0.22) as u8,
        (c[1] as f32 * 0.22) as u8,
        (c[2] as f32 * 0.22) as u8,
    ]
}

/// Shrink `size` until `text` set in `font` fits within `avail` pixels.
fn fit(font: &Font, text: &str, size: f32, avail: f32) -> f32 {
    let w: f32 = text.chars().map(|ch| font.metrics(ch, size).advance_width).sum();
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

/// Subtle top-lit vertical gradient over rows [y0,y1), so a tile reads as a
/// physical button rather than a flat flood.
fn tile_gradient(c: &mut Canvas, bg: [u8; 3], y0: usize, y1: usize) {
    let top = mix(bg, [255, 255, 255], 0.07);
    let bottom = mix(bg, [0, 0, 0], 0.35);
    c.vgradient(y0, y1, top, bottom);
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
