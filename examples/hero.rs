//! Render the A320neo Flight page with sample readings to `docs/preview.png`
//! for the README, using the real renderer so it always reflects the visuals.
//! Run: `cargo run --example hero`

use image::{Rgb, RgbImage};
use rustdecks::render::{parse_color, Cue, Renderer, Style};

const SCALE: u32 = 2;
const KEY: u32 = 90;
const SIDE_W: u32 = 60;
const SCREEN_W: u32 = SIDE_W + 4 * KEY + SIDE_W; // 480
const SCREEN_H: u32 = 3 * KEY; // 270
const LED_H: u32 = 50;
const BG: Rgb<u8> = Rgb([10, 10, 12]);

fn main() {
    let r = Renderer::new().unwrap();
    let mut img = RgbImage::from_pixel(SCREEN_W * SCALE, (SCREEN_H + LED_H) * SCALE, BG);

    let color = |name| parse_color(name).unwrap();
    let s = Style::default();
    let link = Style { cue: Some(Cue::Page), ..s };
    let ptt = Style { cue: Some(Cue::Hold), ..s };

    // Mirrors examples/toliss-a320neo.yaml during a descent.
    let tiles = [
        r.key(Some("SPD"), Some("243"), &link),
        r.key(Some("HDG"), Some("273"), &link),
        r.key(Some("ALT"), Some("8750"), &link),
        r.key(Some("V/S"), Some("-1400"), &link),
        r.annunciator("AP1", true, color("green"), &link),
        r.annunciator("AP2", false, color("green"), &link),
        r.annunciator("A/THR", true, color("green"), &link),
        r.annunciator("APPR", false, color("green"), &link),
        r.annunciator("MASTER WARN", false, color("red"), &s),
        r.annunciator("PTT COP", false, color("deepskyblue"), &ptt),
        r.annunciator("PTT ATC", false, color("orange"), &ptt),
        r.annunciator("MASTER CAUT", false, color("orange"), &s),
    ];
    for (i, buf) in tiles.iter().enumerate() {
        let ox = SIDE_W + (i as u32 % 4) * KEY;
        let oy = (i as u32 / 4) * KEY;
        blit565(&mut img, buf, KEY, KEY, ox, oy);
    }

    // Side strips (encoder cells).
    let left = strip(&[("LEVERS", "CL"), ("HDG", "270"), ("hPa", "1019")]);
    let right = strip(&[("ALT", "5000"), ("V/S", "-1500"), ("SPD", "220")]);
    blit565(&mut img, &r.side_strip(&left, &s), SIDE_W, SCREEN_H, 0, 0);
    blit565(&mut img, &r.side_strip(&right, &s), SIDE_W, SCREEN_H, SIDE_W + 4 * KEY, 0);

    // Round nav LEDs (b0..b7), with the active page in white.
    let leds = ["orange", "white", "blue", "red", "yellow", "green", "red", "orange"];
    for (i, name) in leds.iter().enumerate() {
        let cx = SCREEN_W * (i as u32 * 2 + 1) / 16;
        let cy = SCREEN_H + LED_H / 2;
        disk(&mut img, cx, cy, 13, [46, 52, 60]);
        disk(&mut img, cx, cy, 12, [15, 18, 24]);
        disk(&mut img, cx, cy, 6, color(name));
    }

    std::fs::create_dir_all("docs").unwrap();
    img.save("docs/preview.png").unwrap();
    println!("wrote docs/preview.png ({}x{})", img.width(), img.height());
}

fn strip(cells: &[(&str, &str); 3]) -> [Option<(String, String)>; 3] {
    std::array::from_fn(|i| Some((cells[i].0.to_string(), cells[i].1.to_string())))
}

/// Unpack an RGB565-LE tile and draw it scaled into the big image at (ox, oy).
fn blit565(img: &mut RgbImage, buf: &[u8], w: u32, h: u32, ox: u32, oy: u32) {
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 2) as usize;
            let v = buf[i] as u16 | ((buf[i + 1] as u16) << 8);
            let rgb = Rgb([
                (((v >> 11) & 0x1f) << 3) as u8,
                (((v >> 5) & 0x3f) << 2) as u8,
                ((v & 0x1f) << 3) as u8,
            ]);
            for dy in 0..SCALE {
                for dx in 0..SCALE {
                    img.put_pixel((ox + x) * SCALE + dx, (oy + y) * SCALE + dy, rgb);
                }
            }
        }
    }
}

/// Fill a scaled disk centered at native (cx, cy).
fn disk(img: &mut RgbImage, cx: u32, cy: u32, rad: u32, color: [u8; 3]) {
    let r2 = (rad * rad) as i32;
    for dy in -(rad as i32)..=rad as i32 {
        for dx in -(rad as i32)..=rad as i32 {
            if dx * dx + dy * dy > r2 {
                continue;
            }
            let (px, py) = ((cx as i32 + dx) * SCALE as i32, (cy as i32 + dy) * SCALE as i32);
            for sy in 0..SCALE as i32 {
                for sx in 0..SCALE as i32 {
                    img.put_pixel((px + sx) as u32, (py + sy) as u32, Rgb(color));
                }
            }
        }
    }
}
