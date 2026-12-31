//! Private pipe to the Mac launcher. The window observes the same mirror as
//! the TUI. Only USB input can operate the aircraft here.
use rustdecks::{app, config::Profile, mirror::SharedDeck, sim};
use serde_json::json;
use std::{io, sync::mpsc, thread, time::Duration};

pub fn run(path: Option<String>) -> Result<(), String> {
    // The parent owns the write end. Even a crashed window releases the USB
    // device and WebSocket (X-Plane releases commands on disconnect).
    thread::spawn(|| {
        let _ = io::stdin().read_line(&mut String::new());
        std::process::exit(0);
    });

    let profile = match path {
        Some(path) => Profile::parse(&std::fs::read_to_string(path).map_err(|e| e.to_string())?)?,
        None => wait_for_aircraft()?,
    };
    let icao = profile.aircraft.clone().unwrap_or_default();
    let mirror = SharedDeck::default();
    let reader = mirror.clone();
    let (_input, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut last = String::new();
        loop {
            thread::sleep(Duration::from_millis(250));
            let state = reader.lock().unwrap();
            if state.page.is_empty() {
                continue;
            }
            let message = json!({
                "profile": icao,
                "aircraft": state.aircraft,
                "device": state.device,
                "sim": state.sim,
                "page": state.page,
                "section": state.leds.iter().position(|led| led.rgb == [255; 3])
            })
            .to_string();
            drop(state);
            if last != message {
                println!("{message}");
                last = message;
            }
        }
    });
    app::run_mirrored(profile, mirror, receiver)
}

// Never send inputs to a guessed aircraft when the app starts before the sim.
fn wait_for_aircraft() -> Result<Profile, String> {
    loop {
        let host = sim::discover(Duration::from_secs(2))
            .map(|a| a.host)
            .unwrap_or_else(|| "127.0.0.1".into());
        if let Some(icao) = sim::loaded_aircraft(&host, 8086).filter(|s| !s.is_empty()) {
            if let Some(path) = super::matching_profile(&icao) {
                return Profile::parse(&std::fs::read_to_string(path).map_err(|e| e.to_string())?);
            }
            println!("{}", json!({"waiting": icao}));
        }
        thread::sleep(Duration::from_secs(2));
    }
}

#[cfg(test)]
mod tests {
    use crate::matching_profile;

    #[test]
    fn automatic_selection_requires_a_matching_aircraft() {
        assert_eq!(
            matching_profile("a20n").as_deref(),
            Some("examples/toliss-a320neo.yaml")
        );
        assert!(matching_profile("").is_none());
        assert!(matching_profile("unknown").is_none());
    }
}
