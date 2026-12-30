//! Render sample tiles to PNGs so the rendering can be eyeballed without the
//! hardware. Run: `cargo run --example preview` -> writes /tmp/pg-shots/*.png
//! (each scaled 4x for visibility).

use image::RgbImage;
use rustdecks::render::{icon_glyph, Bar, Cue, Renderer, Style, BAND_AMBER, BAND_GREEN, BAND_RED};

const SCALE: u32 = 4;

fn save(name: &str, w: u32, h: u32, rgb565: &[u8]) {
    let mut img = RgbImage::new(w * SCALE, h * SCALE);
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 2) as usize;
            let v = rgb565[i] as u16 | ((rgb565[i + 1] as u16) << 8);
            let r = (((v >> 11) & 0x1f) << 3) as u8;
            let g = (((v >> 5) & 0x3f) << 2) as u8;
            let b = ((v & 0x1f) << 3) as u8;
            for dy in 0..SCALE {
                for dx in 0..SCALE {
                    img.put_pixel(x * SCALE + dx, y * SCALE + dy, image::Rgb([r, g, b]));
                }
            }
        }
    }
    img.save(name).unwrap();
}

fn main() {
    let r = Renderer::new().unwrap();
    let s = Style::default();
    let dir = "/tmp/pg-shots";
    std::fs::create_dir_all(dir).unwrap();

    let strip = [
        Some(("THR".to_string(), "100%".to_string())),
        Some(("HDG".to_string(), "360".to_string())),
        Some(("QNH".to_string(), "29.92".to_string())),
    ];
    save(&format!("{dir}/strip.png"), 60, 270, &r.side_strip(&strip, &s));
    // Radio-page strip: amber FINE / COARSE step indicators.
    use rustdecks::render::{STEP_COARSE, STEP_FINE};
    let radio_strip = [
        Some(("COM1".to_string(), STEP_COARSE.to_string())),
        Some(("COM2".to_string(), STEP_FINE.to_string())),
        Some(("SQK 12".to_string(), String::new())),
    ];
    save(&format!("{dir}/strip_steps.png"), 60, 270, &r.side_strip(&radio_strip, &s));
    save(&format!("{dir}/key_alt.png"), 90, 90, &r.key(Some("ALT"), Some("5500"), &s));
    save(&format!("{dir}/key_com.png"), 90, 90, &r.key(Some("ACTIVE"), Some("121.300"), &s));
    // Tuning-face highlight: selected digit group amber with an underline.
    use rustdecks::render::HlField;
    save(&format!("{dir}/tune_mhz.png"), 90, 90, &r.key(Some("C1 STBY"), Some("121.900"), &Style { hl: Some(HlField::Int), ..s }));
    save(&format!("{dir}/tune_khz.png"), 90, 90, &r.key(Some("C1 STBY"), Some("121.900"), &Style { hl: Some(HlField::Frac), ..s }));
    // Radio tile: standby (amber, highlighted field) over active (green).
    save(&format!("{dir}/radio_khz.png"), 90, 90, &r.radio_key(Some("121.905"), Some("118.300"), &Style { hl: Some(HlField::Frac), accent: Some([230, 210, 40]), ..s }));
    save(&format!("{dir}/radio_mhz.png"), 90, 90, &r.radio_key(Some("121.905"), Some("118.300"), &Style { hl: Some(HlField::Int), accent: Some([230, 210, 40]), ..s }));
    save(&format!("{dir}/radio_nodata.png"), 90, 90, &r.radio_key(None, None, &Style { hl: Some(HlField::Frac), ..s }));
    save(&format!("{dir}/ann_on.png"), 90, 90, &r.annunciator("BAT 1", true, [40, 200, 60], &s));
    save(&format!("{dir}/ann_off.png"), 90, 90, &r.annunciator("BAT 1", false, [40, 200, 60], &s));
    // Long label: must shrink to fit inside the rounded tile.
    save(&format!("{dir}/ann_long.png"), 90, 90, &r.annunciator("AVIONICS", true, [0, 191, 255], &s));

    // Navigation, command holds and alternate actions use distinct cues.
    let link = Style { cue: Some(Cue::Page), ..s };
    let ptt = Style { cue: Some(Cue::Hold), ..s };
    let long = Style { cue: Some(Cue::LongPress), ..s };
    save(&format!("{dir}/mode_link.png"), 90, 90, &r.annunciator("AP1", true, BAND_GREEN, &link));
    save(&format!("{dir}/ptt.png"), 90, 90, &r.annunciator("PTT COP", false, [0, 191, 255], &ptt));
    save(&format!("{dir}/long_press.png"), 90, 90, &r.key(Some("ALT STEP"), Some("1000 ft"), &long));
    save(&format!("{dir}/selector.png"), 90, 90, &r.key(Some("LAND L"), Some("RETRACT"), &long));

    // Label buttons and the active tab.
    save(&format!("{dir}/btn_master.png"), 90, 90, &r.key(Some("MASTER"), None, &Style { pressable: false, accent: Some([40, 90, 220]), ..s }));
    save(&format!("{dir}/btn_lights.png"), 90, 90, &r.key(Some("LIGHTS"), None, &Style { accent: Some([230, 210, 40]), ..s }));
    save(&format!("{dir}/btn_held.png"), 90, 90, &r.key(Some("LIGHTS"), None, &Style { pressed: true, accent: Some([230, 210, 40]), ..s }));
    save(&format!("{dir}/btn_ground.png"), 90, 90, &r.key(Some("GROUND"), None, &s));
    save(&format!("{dir}/btn_flaps.png"), 90, 90, &r.key(Some("FLAPS UP"), None, &s));
    let glyph = icon_glyph("engine").unwrap();
    save(&format!("{dir}/icon.png"), 90, 90, &r.icon_key(glyph, Some("ENG"), &s));

    // More value readouts and accents.
    save(&format!("{dir}/key_seg.png"), 90, 90, &r.key(Some("STBY"), Some("121.300"), &s));
    save(&format!("{dir}/key_squawk.png"), 90, 90, &r.key(Some("SQUAWK"), Some("1200"), &s));
    // Units and literals set smaller in the label face beside the digits.
    save(&format!("{dir}/key_pct.png"), 90, 90, &r.key(Some("THR"), Some("80%"), &s));
    save(&format!("{dir}/key_ft.png"), 90, 90, &r.key(Some("ALT"), Some("5500 ft"), &s));
    let accent = Style { accent: Some([40, 200, 60]), ..s };
    save(&format!("{dir}/key_accent.png"), 90, 90, &r.key(Some("SPD"), Some("145"), &accent));
    let icon_accent = Style { accent: Some([230, 210, 40]), ..s };
    save(&format!("{dir}/icon_accent.png"), 90, 90, &r.icon_key(glyph, Some("ENG"), &icon_accent));

    // Bar-gauge keys: L/R fuel tanks (Perspective Fuel Qty box as one tile),
    // the same tile with low tanks showing the amber/red bands, and a
    // single-bar variant (e.g. TKS fluid).
    let bar = |tag: Option<char>, frac: f32, text: &str, color: [u8; 3]| Bar {
        tag,
        frac,
        text: text.to_string(),
        color,
    };
    let fuel = [bar(Some('L'), 0.52, "24.1", BAND_GREEN), bar(Some('R'), 0.47, "21.8", BAND_GREEN)];
    save(&format!("{dir}/bars_fuel.png"), 90, 90, &r.bar_key(Some("FUEL GAL"), &fuel, &s));
    let low = [bar(Some('L'), 0.19, "8.7", BAND_AMBER), bar(Some('R'), 0.07, "3.4", BAND_RED)];
    save(&format!("{dir}/bars_low.png"), 90, 90, &r.bar_key(Some("FUEL GAL"), &low, &s));
    let accent_bars = Style { accent: Some([0, 191, 255]), ..s };
    save(&format!("{dir}/bars_accent.png"), 90, 90, &r.bar_key(Some("FUEL GAL"), &fuel, &accent_bars));
    let tks = [bar(None, 0.8, "3.2", BAND_GREEN)];
    save(&format!("{dir}/bars_tks.png"), 90, 90, &r.bar_key(Some("TKS GAL"), &tks, &s));

    println!("wrote {dir}/*.png");
}
