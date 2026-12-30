//! `cargo hero` renders the documentation from the aircraft profiles, offline.

use fontdue::Font;
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ImageEncoder, Rgba, RgbaImage};
use rustdecks::app::{preview, PagePreview};
use rustdecks::config::Profile;
use rustdecks::device::{KEY_SIZE, SIDE_H, SIDE_W};
use rustdecks::sim::DataValue::{self, Array, Num};
use std::fs::File;
use std::io::BufWriter;

fn main() -> Result<(), String> {
    let font = Font::from_bytes(
        include_bytes!("../assets/fonts/D-DIN-Bold.otf") as &[u8],
        Default::default(),
    )?;
    for (aircraft, page, output) in [
        ("toliss-a320neo", "pfi", "preview"),
        ("toliss-a320neo", "ap", "a320-fcu"),
        ("toliss-a320neo", "switches_lights", "a320-lights"),
        ("cessna-172", "radios", "cessna-radios"),
        ("boeing-737-800", "systems", "737-systems"),
    ] {
        let path = format!("examples/{aircraft}.yaml");
        let profile =
            Profile::parse(&std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?)?;
        // Leave COM2 in coarse mode to show both tuning steps.
        let coarse: &[u8] = if page == "radios" { &[1] } else { &[] };
        let view = preview(profile, page, sample, coarse)?;
        let image = deck(view, &font);
        let path = format!("docs/{output}.png");
        let file = BufWriter::new(File::create(&path).map_err(|e| format!("{path}: {e}"))?);
        PngEncoder::new_with_quality(file, CompressionType::Best, FilterType::Adaptive)
            .write_image(
                &image,
                image.width(),
                image.height(),
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|e| e.to_string())?;
        println!("{aircraft}/{page} -> {path}");
    }
    Ok(())
}

// Synthetic readings only. Fail visibly when a new instrument needs a sample.
fn sample(name: &str) -> DataValue {
    match name {
        "sim/cockpit2/gauges/indicators/airspeed_kts_pilot" => Num(243.2),
        "sim/cockpit2/gauges/indicators/heading_AHARS_deg_mag_pilot" => Num(273.0),
        "sim/cockpit2/gauges/indicators/altitude_ft_pilot" => Num(8750.0),
        "sim/cockpit2/gauges/indicators/vvi_fpm_pilot" => Num(-1400.0),
        "sim/cockpit2/gauges/actuators/barometer_setting_in_hg_pilot" => Num(30.09),
        "sim/cockpit2/autopilot/heading_dial_deg_mag_pilot" => Num(270.0),
        "sim/cockpit2/autopilot/altitude_dial_ft" => Num(5000.0),
        "sim/cockpit2/autopilot/vvi_dial_fpm" => Num(-1500.0),
        "sim/cockpit2/autopilot/airspeed_dial_kts_mach" => Num(220.0),
        "sim/flightmodel/engine/ENGN_thro" => Array(vec![0.72, 0.72]),
        "AirbusFBW/throttle_input" => Array(vec![0.695, 0.695]),
        "AirbusFBW/AP1Engage" | "AirbusFBW/SeatBeltSignsOn" | "ckpt/oh/nosmoking/anim" => Num(1.0),
        "AirbusFBW/ATHRmode" => Num(2.0),
        "AirbusFBW/OHPLightSwitches" => Array(vec![1., 0., 1., 0., 0., 0., 0., 1.]),
        "AirbusFBW/THRLeverMode"
        | "AirbusFBW/AP2Engage"
        | "AirbusFBW/APPRilluminated"
        | "AirbusFBW/BaroStdCapt"
        | "AirbusFBW/LOCilluminated"
        | "AirbusFBW/MasterWarn"
        | "AirbusFBW/MasterCaut"
        | "sim/cockpit2/autopilot/airspeed_is_mach"
        | "xcopilot/ptt_active"
        | "xcopilot/radio_ptt_active" => Num(0.0),
        "sim/cockpit2/radios/actuators/com1_frequency_hz_833" => Num(121700.0),
        "sim/cockpit2/radios/actuators/com1_standby_frequency_hz_833" => Num(119225.0),
        "sim/cockpit2/radios/actuators/com2_frequency_hz_833" => Num(124850.0),
        "sim/cockpit2/radios/actuators/com2_standby_frequency_hz_833" => Num(122800.0),
        "sim/cockpit/radios/nav1_freq_hz" => Num(11030.0),
        "sim/cockpit/radios/nav1_stdby_freq_hz" => Num(10840.0),
        "sim/cockpit/radios/nav2_freq_hz" => Num(11350.0),
        "sim/cockpit/radios/nav2_stdby_freq_hz" => Num(11560.0),
        "sim/cockpit/radios/adf1_freq_hz" => Num(364.0),
        "sim/cockpit/radios/adf1_stdby_freq_hz" => Num(392.0),
        "sim/cockpit/radios/transponder_code" => Num(4275.0),
        _ => panic!("no preview reading for {name}"),
    }
}

// Illustrate the controls around the screen. Keep every display pixel at 2x.
const KEY: u32 = KEY_SIZE as u32 * 2;
const SIDE: u32 = SIDE_W as u32 * 2;
const SCREEN_W: u32 = 2 * SIDE + 4 * KEY;
const SCREEN_H: u32 = SIDE_H as u32 * 2;
const LEFT: u32 = 120;
const TOP: u32 = 28;
const WIDTH: u32 = 2 * LEFT + SCREEN_W;
const HEIGHT: u32 = TOP + SCREEN_H + 112;

fn deck(view: PagePreview, font: &Font) -> RgbaImage {
    let mut img = RgbaImage::from_fn(WIDTH, HEIGHT, |x, y| {
        let dx = (36.0 - x.min(WIDTH - 1 - x) as f32).max(0.0);
        let dy = (36.0 - y.min(HEIGHT - 1 - y) as f32).max(0.0);
        let edge = 36.0 - dx.hypot(dy);
        let light = 1.0 - y as f32 / HEIGHT as f32;
        let mut c = grey(16.0 + 17.0 * light);
        if edge < 4.0 {
            c = grey(6.0 + light * edge * 20.0);
        }
        c[3] = (edge * 255.0) as u8;
        if (LEFT - 5..LEFT + SCREEN_W + 5).contains(&x)
            && (TOP - 5..TOP + SCREEN_H + 5).contains(&y)
        {
            c = grey(3.0);
        }
        c
    });
    for (i, buf) in view.keys.iter().enumerate() {
        let i = i as u32;
        blit(
            &mut img,
            buf,
            KEY,
            LEFT + SIDE + i % 4 * KEY,
            TOP + i / 4 * KEY,
        );
    }
    for (i, strip) in view.strips.iter().enumerate() {
        blit(
            &mut img,
            strip,
            SIDE,
            LEFT + i as u32 * (SCREEN_W - SIDE),
            TOP,
        );
        let x = LEFT / 2 + i as u32 * (WIDTH - LEFT);
        for row in 0..3 {
            control(&mut img, x, TOP + KEY / 2 + row * KEY, 43, None);
        }
    }
    for (i, rgb) in view.leds.iter().enumerate() {
        let x = LEFT + (2 * i as u32 + 1) * SCREEN_W / 16;
        let y = TOP + SCREEN_H + 54;
        control(&mut img, x, y, 31, Some(*rgb));
        if i == 0 {
            // Four squares for the page menu.
            for v in 0..20 {
                for u in 0..20 {
                    if u % 12 < 8 && v % 12 < 8 {
                        img.put_pixel(x + u - 10, y + v - 10, grey(222.0));
                    }
                }
            }
            continue;
        }
        let (m, mask) = font.rasterize((b'0' + i as u8) as char, 29.0);
        for (j, a) in mask.iter().enumerate() {
            let px = x + (j % m.width) as u32 - m.width as u32 / 2;
            let py = y + (j / m.width) as u32 - m.height as u32 / 2;
            let color = img.get_pixel_mut(px, py);
            *color = blend(*color, grey(223.0), *a as f32 / 255.0);
        }
    }
    img
}

// Expand RGB565 little-endian without interpolating the instrument faces.
fn blit(img: &mut RgbaImage, buf: &[u8], width: u32, x: u32, y: u32) {
    let (pixels, rest) = buf.as_chunks::<2>();
    assert!(rest.is_empty());
    for (i, &pair) in pixels.iter().enumerate() {
        let v = u16::from_le_bytes(pair);
        let c = Rgba([
            ((v >> 11) << 3) as u8,
            ((v >> 5) << 2) as u8,
            (v << 3) as u8,
            255,
        ]);
        let px = x + i as u32 * 2 % width;
        let py = y + i as u32 / (width / 2) * 2;
        for dy in 0..2 {
            for dx in 0..2 {
                img.put_pixel(px + dx, py + dy, c);
            }
        }
    }
}

fn grey(v: f32) -> Rgba<u8> {
    Rgba([v as u8, (v + 2.0) as u8, (v + 5.0) as u8, 255])
}

fn blend(a: Rgba<u8>, b: Rgba<u8>, t: f32) -> Rgba<u8> {
    Rgba(std::array::from_fn(|i| {
        (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t.clamp(0., 1.)) as u8
    }))
}

fn control(img: &mut RgbaImage, x: u32, y: u32, radius: u32, led: Option<[u8; 3]>) {
    let r = radius as f32;
    let pad = radius + 14;
    for py in y - pad..=y + pad {
        for px in x - pad..=x + pad {
            let (u, v) = (px as f32 - x as f32, py as f32 - y as f32);
            let d = u.hypot(v);
            let light = (1.0 - (v + 0.3 * u) / r) * 0.5;
            let pixel = img.get_pixel_mut(px, py);
            let mut c = blend(*pixel, grey(0.), (r + 10.0 - u.hypot(v - 4.0)) / 10.0);
            if let Some([red, green, blue]) = led {
                let ring = Rgba([red, green, blue, 255]);
                let dist = (d - r + 1.0).abs();
                c = blend(c, ring, 0.35 * (1.0 - dist / 9.0));
                c = blend(c, ring, 2.4 - dist);
                c = blend(c, grey(12.0 + 25.0 * light), r - d - 1.8);
            } else {
                let grip = (u.atan2(v) * 60.0).cos();
                c = blend(c, grey(22.0 + light * 64.0 + grip * 15.0), r - d + 1.0);
                c = blend(c, grey(12.0 + light * 112.0), r - d - 2.5);
                c = blend(c, grey(26.0 + light * 29.0), r - d - 4.5);
            }
            *pixel = c;
        }
    }
}
