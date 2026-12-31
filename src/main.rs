//! rustdecks — a lean Loupedeck Live controller for X-Plane 12.
//!
//! Command-line entry: run a profile (headless or under the TUI), validate
//! one, or run the hardware/sim smoke tests.

mod desktop;

use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustdecks::config::Profile;
use rustdecks::device::LoupedeckLive;
use rustdecks::{app, render, sim};

/// Fallback profile when the sim can't be asked what aircraft is loaded.
const DEFAULT_PROFILE: &str = "examples/cirrus-sr22.yaml";
/// Directory scanned for profiles by aircraft autodetect.
const PROFILE_DIR: &str = "examples";
/// How long autodetect waits for a sim that is beaconing (so running) but
/// can't name its aircraft yet — X-Plane still starting or loading one.
const AUTODETECT_WAIT: Duration = Duration::from_secs(60);

fn main() -> ExitCode {
    let arg = match std::env::args().nth(1) {
        Some(a) if a == "-h" || a == "--help" => {
            eprintln!("usage: rustdecks                  (tui; profile picked by the sim's aircraft)");
            eprintln!("       rustdecks <profile.yaml>   (headless)");
            eprintln!("       rustdecks tui [profile.yaml]");
            eprintln!("       rustdecks check <profile.yaml>");
            eprintln!("       rustdecks probe");
            eprintln!("       rustdecks buzz [hex]      (cycle haptic patterns, or fire one)");
            eprintln!("       rustdecks simprobe [dataref]");
            return ExitCode::FAILURE;
        }
        Some(a) => a,
        None => return tui(None),
    };

    if arg == "desktop" {
        return match desktop::run(std::env::args().nth(2)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                println!("{}", serde_json::json!({ "error": error }));
                ExitCode::FAILURE
            }
        };
    }
    if arg == "probe" {
        return probe();
    }
    if arg == "buzz" {
        return buzz(std::env::args().nth(2));
    }
    if arg == "simprobe" {
        return simprobe(std::env::args().nth(2));
    }
    if arg == "check" {
        return check(std::env::args().nth(2));
    }
    if arg == "tui" {
        return tui(std::env::args().nth(2));
    }
    let profile = match load_profile(&arg) {
        Ok(p) => p,
        Err(code) => return code,
    };
    match app::run(profile) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Launch the terminal dashboard (monitor + virtual deck). Without an explicit
/// profile, pick one by asking the sim what aircraft is loaded.
fn tui(path: Option<String>) -> ExitCode {
    let path = path.unwrap_or_else(autodetect_profile);
    let profile = match load_profile(&path) {
        Ok(p) => p,
        Err(code) => return code,
    };
    match rustdecks::tui::run(profile) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Read and validate a profile, reporting any failure on stderr.
fn load_profile(path: &str) -> Result<Profile, ExitCode> {
    let yaml = std::fs::read_to_string(path).map_err(|e| {
        eprintln!("cannot read {path}: {e}");
        ExitCode::FAILURE
    })?;
    Profile::parse(&yaml).map_err(|e| {
        eprintln!("{path}: {e}");
        ExitCode::FAILURE
    })
}

/// Pick the profile for a no-args launch: discover the sim, ask which
/// aircraft is loaded, and take the first profile in `examples/` declaring
/// that ICAO. A beaconing sim gets `AUTODETECT_WAIT` to answer, so a launch
/// during X-Plane's startup doesn't fall back. Sim absent or nothing
/// matching -> the default profile.
fn autodetect_profile() -> String {
    let (host, beaconing) = match sim::discover(Duration::from_secs(2)) {
        Some(a) => (a.host, true),
        None => ("127.0.0.1".to_string(), false),
    };
    let started = Instant::now();
    let mut waiting = false;
    let icao = loop {
        match sim::loaded_aircraft(&host, 8086) {
            Some(icao) if !icao.is_empty() => break icao,
            _ if beaconing && started.elapsed() < AUTODETECT_WAIT => {
                if !waiting {
                    eprintln!("autodetect: sim found, waiting for it to load an aircraft…");
                    waiting = true;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
            _ => {
                eprintln!("autodetect: no sim answered; using {DEFAULT_PROFILE}");
                return DEFAULT_PROFILE.to_string();
            }
        }
    };
    if let Some(path) = matching_profile(&icao) {
        eprintln!("autodetect: sim reports {icao}; using {path}");
        return path;
    }
    eprintln!("autodetect: sim reports {icao} but no profile declares it; using {DEFAULT_PROFILE}");
    DEFAULT_PROFILE.to_string()
}

fn matching_profile(icao: &str) -> Option<String> {
    let mut paths: Vec<_> = std::fs::read_dir(PROFILE_DIR)
        .map(|d| d.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default();
    paths.sort();
    for p in paths {
        if p.extension().is_none_or(|x| x != "yaml") {
            continue;
        }
        let Ok(yaml) = std::fs::read_to_string(&p) else { continue };
        let Ok(profile) = Profile::parse(&yaml) else { continue };
        if profile.aircraft.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(icao)) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

/// Parse and validate a profile without touching hardware or the sim.
fn check(path: Option<String>) -> ExitCode {
    let Some(path) = path else {
        eprintln!("usage: rustdecks check <profile.yaml>");
        return ExitCode::FAILURE;
    };
    match load_profile(&path) {
        Ok(p) => {
            println!("ok: {} pages, home `{}`", p.pages.len(), p.home);
            ExitCode::SUCCESS
        }
        Err(code) => code,
    }
}

/// Haptic tuning: fire one raw pattern byte, or cycle the firmware's whole
/// table (names from dlicudi/python-loupedeck-live) so the patterns for
/// swap/toggle/guard can be chosen by feel.
fn buzz(pattern: Option<String>) -> ExitCode {
    const PATTERNS: &[(&str, u8)] = &[
        ("SHORT", 0x01), ("MEDIUM", 0x0A), ("LONG", 0x0F), ("LOW", 0x31),
        ("SHORT_LOW", 0x32), ("SHORT_LOWER", 0x33), ("LOWER", 0x40), ("LOWEST", 0x41),
        ("DESCEND_SLOW", 0x46), ("DESCEND_MED", 0x47), ("DESCEND_FAST", 0x48),
        ("ASCEND_SLOW", 0x52), ("ASCEND_MED", 0x53), ("ASCEND_FAST", 0x58),
        ("REV_SLOWEST", 0x5E), ("REV_SLOW", 0x5F), ("REV_MED", 0x60),
        ("REV_FAST", 0x61), ("REV_FASTER", 0x62), ("REV_FASTEST", 0x63),
        ("RISE_FALL", 0x6A), ("BUZZ", 0x70), ("RUMBLE5", 0x77), ("RUMBLE4", 0x78),
        ("RUMBLE3", 0x79), ("RUMBLE2", 0x7A), ("RUMBLE1", 0x7B),
    ];
    let Some(port) = LoupedeckLive::find_port() else {
        eprintln!("no Loupedeck found (VID 0x2EC2). Is it plugged in?");
        return ExitCode::FAILURE;
    };
    let mut dev = match LoupedeckLive::connect(&port) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("connect failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(hex) = pattern {
        let Ok(byte) = u8::from_str_radix(hex.trim_start_matches("0x"), 16) else {
            eprintln!("not a hex byte: {hex}");
            return ExitCode::FAILURE;
        };
        println!("firing 0x{byte:02x}");
        let _ = dev.vibrate_raw(byte);
        std::thread::sleep(std::time::Duration::from_millis(1500));
        return ExitCode::SUCCESS;
    }
    println!("cycling {} patterns, 2s apart — note the ones you can feel:", PATTERNS.len());
    for (name, byte) in PATTERNS {
        println!("  0x{byte:02x}  {name}");
        let _ = dev.vibrate_raw(*byte);
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    ExitCode::SUCCESS
}

/// Hardware smoke test: connect, light up, and print input events for 15s.
fn probe() -> ExitCode {
    let port = match LoupedeckLive::find_port() {
        Some(p) => p,
        None => {
            eprintln!("no Loupedeck found (VID 0x2EC2). Is it plugged in?");
            return ExitCode::FAILURE;
        }
    };
    println!("found Loupedeck at {port}");

    let mut dev = match LoupedeckLive::connect(&port) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("connect failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("connected; handshake ok");

    let reader = match dev.reader() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("reader clone failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || reader.run(tx));

    // Output smoke test: brightness up, light b0..b7, render labeled keys + a strip.
    let _ = dev.set_brightness(0.7);
    for i in 0..8u8 {
        let _ = dev.set_button_color(i, [0, 80, 0]);
    }
    let r = render::Renderer::new().expect("font load");
    let style = render::Style::default();
    let demo = [(0u8, "GEN", "ON"), (1, "BAT", "24.8"), (5, "ALT", "5500")];
    for (idx, label, value) in demo {
        let _ = dev.draw_key(idx, &r.key(Some(label), Some(value), &style));
    }
    let strip = [
        Some(("THR".to_string(), "80%".to_string())),
        Some(("PRP".to_string(), "2400".to_string())),
        Some(("MIX".to_string(), "RICH".to_string())),
    ];
    let _ = dev.draw_left(&r.side_strip(&strip, &style));
    let _ = dev.refresh();
    println!("rendered keys + left strip; now listening for input (15s)...");

    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(ev) => println!("  {ev:?}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                eprintln!("reader thread ended");
                break;
            }
        }
    }
    println!("probe done");
    ExitCode::SUCCESS
}

/// X-Plane smoke test: discover (or use 127.0.0.1), subscribe to a dataref, and
/// print live values for 10s.
fn simprobe(dataref: Option<String>) -> ExitCode {
    let dataref = dataref
        .unwrap_or_else(|| "sim/flightmodel/position/indicated_airspeed".to_string());

    let host = match sim::discover(Duration::from_secs(5)) {
        Some(addr) => {
            println!(
                "beacon: X-Plane {} at {}",
                addr.xplane_version, addr.host
            );
            addr.host
        }
        None => {
            println!("no beacon; trying 127.0.0.1");
            "127.0.0.1".to_string()
        }
    };

    let (sim, updates) = match sim::Sim::connect(&host, 8086) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("connect failed: {e}");
            return ExitCode::FAILURE;
        }
    };
    println!("connected to Web API");

    let (name, index) = sim::split_ref(&dataref);
    let meta = match sim.dataref(name) {
        Some(m) => m,
        None => {
            eprintln!("dataref not found: {name}");
            return ExitCode::FAILURE;
        }
    };
    println!("resolved {name} -> id {} (writable: {})", meta.id, meta.writable);
    sim.subscribe(&[meta.id]);
    println!("subscribed; printing {dataref} for 10s...");

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match updates.recv_timeout(Duration::from_millis(200)) {
            Ok(up) if up.id == meta.id => {
                println!("  {dataref} = {:?}", up.value.scalar(index));
            }
            Ok(_) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    println!("simprobe done");
    ExitCode::SUCCESS
}
