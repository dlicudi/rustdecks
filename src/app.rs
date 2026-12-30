//! The wiring loop: connect to the deck and X-Plane, then translate device
//! input into sim commands and sim value updates into redraws.
//!
//! Threading: the device-read thread and the sim WebSocket thread each forward
//! into one unified channel; the main thread blocks on it, coalesces bursts,
//! and redraws only surfaces whose displayed text actually changed.
//!
//! Both connections are supervised: a connector thread (re)establishes the
//! session with backoff and delivers it as an event, so X-Plane can start
//! after rustdecks, quit, and come back without a restart — and the deck can
//! be unplugged and replugged the same way.

use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crate::config::{Action, Device, Draw, Encoder, Led, Profile};
use crate::device::{Event, Haptic, LoupedeckLive, Reader};
use crate::mirror::{Cell, DeckState, KeyKind, KeyView, LedView, SharedDeck};
use crate::render::{self, Cue, Renderer, Style};
use crate::sim::{self, DataValue, Sim, Update};

/// Most recent input events kept for the TUI mirror.
const EVENT_LOG: usize = 12;

/// A key held at least this long fires its `long_press` action on release.
const LONG_PRESS: Duration = Duration::from_millis(500);
/// Marker appended to an encoder's side-cell label while it's in coarse mode.
const COARSE_MARK: &str = " \u{bb}";
/// X-Plane reports selected knots and Mach through the same numeric dataref.
const SPEED_DIAL: &str = "sim/cockpit2/autopilot/airspeed_dial_kts_mach";
const MACH_MODE: &str = "sim/cockpit2/autopilot/airspeed_is_mach";
const TOLISS_LEVERS: &str = "AirbusFBW/throttle_input";
const TOLISS_LEVER_MODE: &str = "AirbusFBW/THRLeverMode";
/// A tuning-field selection clears after this much inactivity, so a field
/// highlighted and forgotten doesn't surprise the next knob turn.
const SELECT_TIMEOUT: Duration = Duration::from_secs(10);
/// While some of the page's datarefs don't resolve (X-Plane still loading
/// the aircraft), lookups are retried this often.
const RESOLVE_RETRY: Duration = Duration::from_secs(2);
/// REST time one resolve pass may spend before leaving the rest for the next
/// retry: a still-loading sim can hang each lookup up to its timeout, and the
/// pass runs on the main loop.
const RESOLVE_BUDGET: Duration = Duration::from_millis(300);

enum AppEvent {
    Input(Event),
    Data(Update),
    /// A (re)connected sim session and the host it was found at, delivered
    /// by the connector thread.
    SimUp(Sim, Receiver<Update>, String),
    /// The sim WebSocket thread exited; the session is gone.
    SimDown,
    /// A (re)connected deck (and its port), delivered by the connector thread.
    DeviceUp(LoupedeckLive, String),
    /// The device reader thread exited; the deck is gone.
    DeviceDown,
}

/// Run normally (drives the physical deck only).
pub fn run(profile: Profile) -> Result<(), String> {
    run_inner(profile, None, None)
}

/// The same RGB565 buffers and RGB button colours sent to the deck.
pub struct PagePreview {
    pub keys: [Vec<u8>; 12],
    pub strips: [Vec<u8>; 2],
    pub leds: [[u8; 3]; 8],
}

/// Render a profile offline for the documentation. No USB or sim connection.
pub fn preview(
    profile: Profile,
    page: &str,
    sample: impl Fn(&str) -> DataValue,
    coarse: &[u8],
) -> Result<PagePreview, String> {
    if !profile.pages.contains_key(page) {
        return Err(format!("unknown page `{page}`"));
    }
    let (tx, _rx) = mpsc::channel();
    let mut app = App::new(profile, Renderer::new()?, None, String::new(), None, String::new(), tx);
    app.load_page(page);
    for reference in app.page_value_refs() {
        let (name, _) = sim::split_ref(&reference);
        if !app.dr_ids.contains_key(name) {
            let id = app.dr_ids.len() as i64;
            app.dr_ids.insert(name.to_owned(), id);
            app.values.insert(id, sample(name));
        }
    }
    for &enc in coarse {
        if !app.encoder_is_stepped(enc) {
            return Err(format!("e{enc} has no coarse setting on `{page}`"));
        }
        app.toggle_step(enc);
    }
    Ok(PagePreview {
        keys: std::array::from_fn(|i| app.key_pixels(&app.tile(i as u8))),
        strips: std::array::from_fn(|side| {
            app.renderer.side_strip(&app.strip_cells(side), &Style::default())
        }),
        leds: std::array::from_fn(|i| app.led_view(i as u8).rgb),
    })
}

/// Run while publishing snapshots to `mirror` and accepting injected input
/// (used by the TUI). Returns only on error.
pub fn run_mirrored(
    profile: Profile,
    mirror: SharedDeck,
    inject: Receiver<Event>,
) -> Result<(), String> {
    run_inner(profile, Some(mirror), Some(inject))
}

fn run_inner(
    profile: Profile,
    mirror: Option<SharedDeck>,
    inject: Option<Receiver<Event>>,
) -> Result<(), String> {
    // Only the Loupedeck Live is supported; this match forces a decision here
    // when another device variant is added.
    match profile.device {
        Device::LoupedeckLive => {}
    }
    // Under the TUI (mirror present) the terminal is in raw/alt-screen mode, so
    // status lines must stay quiet.
    let verbose = mirror.is_none();

    // --- Device --- (optional: the TUI can run as a virtual deck with none)
    let connected =
        LoupedeckLive::find_port().and_then(|p| LoupedeckLive::connect(&p).ok().map(|d| (d, p)));
    let (mut device, device_status) = match connected {
        Some((d, port)) => {
            if verbose { println!("device: connected at {port}"); }
            (Some(d), format!("connected {port}"))
        }
        None if mirror.is_some() => {
            if verbose { eprintln!("device: none found; TUI virtual-deck mode"); }
            (None, "offline".to_string())
        }
        None => return Err("no Loupedeck found (VID 0x2EC2); is it plugged in?".into()),
    };
    if let Some(d) = &mut device {
        d.set_brightness(profile.brightness).map_err(|e| e.to_string())?;
    }

    // --- Simulator ---
    // The deck still renders (icons, labels, nav, LEDs) without the sim, so we
    // never block on it — not even on beacon discovery: a connector thread
    // finds the sim and delivers each session as a SimUp event, retrying with
    // backoff (and re-discovering) whenever the connection is missing or lost.
    let host = profile.sim.host.clone();
    if verbose { println!("sim: connecting {host}:{}", profile.sim.port); }

    let renderer = Renderer::new()?;

    // --- Unified event channel ---
    let (tx, rx) = mpsc::channel::<AppEvent>();
    match &device {
        Some(d) => watch_device(d.reader().map_err(|e| e.to_string())?, tx.clone()),
        // Virtual-deck mode: adopt a deck plugged in later.
        None => spawn_device_connector(tx.clone()),
    }
    spawn_sim_connector(host.clone(), profile.sim.port, tx.clone());
    if let Some(inject) = inject {
        forward(inject, tx.clone(), AppEvent::Input); // TUI keyboard -> synthetic input
    }

    let mut app = App::new(profile, renderer, device, device_status, mirror, host, tx);

    let home = app.profile.home.clone();
    app.load_page(&home);
    app.publish();
    if verbose { println!("running page `{home}`; Ctrl-C to exit"); }

    // --- Main loop: block (with an idle tick for timeouts and retries), drain
    // the burst, then redraw what changed ---
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(ev) => app.apply(ev),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                app.retry_unresolved();
                app.redraw_changed();
                app.publish();
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        while let Ok(ev) = rx.try_recv() {
            app.apply(ev);
        }
        match app.pending_page.take() {
            Some(page) => app.load_page(&page),
            None => {
                app.retry_unresolved();
                app.redraw_changed();
            }
        }
        app.update_rate();
        app.publish();
    }
    Ok(())
}

/// Spawn a thread forwarding every item of `rx` into `tx`, wrapped by `wrap`.
fn forward<T: Send + 'static>(
    rx: Receiver<T>,
    tx: mpsc::Sender<AppEvent>,
    wrap: fn(T) -> AppEvent,
) {
    thread::spawn(move || {
        for item in rx {
            if tx.send(wrap(item)).is_err() {
                break;
            }
        }
    });
}

/// Run the device reader on its own thread, forwarding input into the app
/// channel; when the reader exits (port gone), signal DeviceDown so the app
/// starts reconnecting.
fn watch_device(reader: Reader, tx: mpsc::Sender<AppEvent>) {
    thread::spawn(move || {
        let (dev_tx, dev_rx) = mpsc::channel();
        thread::spawn(move || reader.run(dev_tx));
        for ev in dev_rx {
            if tx.send(AppEvent::Input(ev)).is_err() {
                return;
            }
        }
        let _ = tx.send(AppEvent::DeviceDown);
    });
}

/// Find and connect a Loupedeck, retrying with backoff, and deliver it as a
/// DeviceUp event. One-shot: the thread exits once it connects.
fn spawn_device_connector(tx: mpsc::Sender<AppEvent>) {
    thread::spawn(move || {
        let mut delay = Duration::from_secs(1);
        loop {
            if let Some(port) = LoupedeckLive::find_port() {
                if let Ok(d) = LoupedeckLive::connect(&port) {
                    let _ = tx.send(AppEvent::DeviceUp(d, port));
                    return;
                }
            }
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
    });
}

/// Forward sim value updates into the app channel; when the stream ends (the
/// WebSocket thread exited), signal SimDown so the app starts reconnecting.
fn watch_sim(updates: Receiver<Update>, tx: mpsc::Sender<AppEvent>) {
    thread::spawn(move || {
        for up in updates {
            if tx.send(AppEvent::Data(up)).is_err() {
                return;
            }
        }
        let _ = tx.send(AppEvent::SimDown);
    });
}

/// Connect to the sim, retrying with exponential backoff, and deliver the
/// session as a SimUp event. One-shot: the thread exits once it connects.
/// `host` may be `"auto"`: each attempt then listens for the X-Plane beacon
/// (falling back to 127.0.0.1), so a sim started later elsewhere is found.
fn spawn_sim_connector(host: String, port: u16, tx: mpsc::Sender<AppEvent>) {
    thread::spawn(move || {
        let mut delay = Duration::from_secs(1);
        loop {
            let target = if host == "auto" {
                sim::discover(Duration::from_secs(2))
                    .map_or_else(|| "127.0.0.1".to_string(), |a| a.host)
            } else {
                host.clone()
            };
            if let Ok((sim, updates)) = Sim::connect(&target, port) {
                let _ = tx.send(AppEvent::SimUp(sim, updates, target));
                return;
            }
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
    });
}

/// What one key shows, fully resolved: both the device render input and the
/// change-tracking key (a redraw happens only when this differs).
#[derive(Debug, Clone, PartialEq)]
enum Tile {
    Blank,
    /// Nav/menu key: an icon glyph with an optional label.
    Icon { glyph: char, label: Option<String>, style: Style },
    /// Warning lamp, lit at value >= 0.5.
    Annunciator { label: String, lit: bool, color: [u8; 3], style: Style },
    /// One or two vertical tanks with readouts.
    Bars { label: Option<String>, bars: Vec<render::Bar>, style: Style },
    /// Standby over active frequency.
    Radio { stby: Option<String>, act: Option<String>, style: Style },
    /// A label and/or value readout; label-only renders as a button.
    Text { label: Option<String>, value: Option<String>, style: Style },
}

/// A side strip's three (label, value) cells, top to bottom.
type Strip = [Option<(String, String)>; 3];

struct App {
    profile: Profile,
    device: Option<LoupedeckLive>,
    sim: Option<Sim>,
    renderer: Renderer,
    values: HashMap<i64, DataValue>,
    dr_ids: HashMap<String, i64>,
    cmd_ids: HashMap<String, i64>,
    /// Dataref ids with a live subscription this session (the current page's).
    subscribed: Vec<i64>,
    /// When the last resolve pass left some of the page's datarefs
    /// unresolved (None = all resolved); drives `retry_unresolved`.
    unresolved_at: Option<Instant>,
    current_page: String,
    pending_page: Option<String>,
    /// Current page's encoders/leds, profile defaults merged with page overrides.
    eff_encoders: [Option<Encoder>; 6],
    eff_leds: [Option<Led>; 8],
    key_pressed: [bool; 12],
    /// When a held key has a `long_press` bound: the press time, so the
    /// release can pick between the short and long action.
    key_down: [Option<Instant>; 12],
    /// The command a `hold` key began on touch, ended on release. Kept by
    /// name so the release finds it even if the page changed mid-hold.
    key_hold: [Option<String>; 12],
    enc_pressed: [bool; 6],
    /// Per-encoder tuning-field selection: `Some((coarse, when))` — coarse
    /// turns fire `turn_*_coarse`, fine turns the plain actions (as does no
    /// selection). Set by pushing the knob or tapping the side cell;
    /// stamped for the inactivity timeout; reset on every page load.
    enc_sel: [Option<(bool, Instant)>; 6],
    /// Last requested raw setting during a burst of turns. Displayed
    /// values always come from the aircraft, never this prediction.
    enc_target: [Option<(f64, Instant)>; 6],
    /// Side-cell touch state, for rising-edge detection (like `enc_pressed`).
    side_touched: [bool; 6],

    btn_pressed: [bool; 8],
    /// Last tile pushed per key and last cells per strip (left, right), to
    /// suppress redundant redraws.
    last_keys: [Option<Tile>; 12],
    last_strips: [Option<Strip>; 2],
    /// Framebuffers written since the last screen refresh.
    unrefreshed: bool,
    /// TUI mirror (None when driving only the physical deck).
    mirror: Option<SharedDeck>,
    events: VecDeque<String>,
    device_status: String,
    sim_status: String,
    /// Loaded aircraft ("ICAO · description"), fetched once per sim session.
    aircraft: String,
    /// Configured sim host (may be `"auto"`), kept for reconnects.
    sim_host: String,
    /// Handle back into the unified channel, for wiring up sim sessions that
    /// arrive after startup (update watching + reconnect).
    tx: mpsc::Sender<AppEvent>,
    /// Throughput metering for the TUI: dataref updates in, redraws pushed out.
    updates: u64,
    total_updates: u64,
    rate: f64,
    redraws: u64,
    total_redraws: u64,
    redraw_rate: f64,
    window: Instant,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        profile: Profile,
        renderer: Renderer,
        device: Option<LoupedeckLive>,
        device_status: String,
        mirror: Option<SharedDeck>,
        sim_host: String,
        tx: mpsc::Sender<AppEvent>,
    ) -> App {
        App {
            profile,
            device,
            sim: None,
            renderer,
            values: HashMap::new(),
            dr_ids: HashMap::new(),
            cmd_ids: HashMap::new(),
            subscribed: Vec::new(),
            unresolved_at: None,
            current_page: String::new(),
            pending_page: None,
            eff_encoders: Default::default(),
            eff_leds: Default::default(),
            key_pressed: [false; 12],
            key_down: [None; 12],
            key_hold: std::array::from_fn(|_| None),
            enc_pressed: [false; 6],
            enc_sel: [None; 6],
            enc_target: [None; 6],
            side_touched: [false; 6],
            btn_pressed: [false; 8],
            last_keys: Default::default(),
            last_strips: Default::default(),
            unrefreshed: false,
            mirror,
            events: VecDeque::new(),
            device_status,
            sim_status: format!("connecting {sim_host}"),
            aircraft: String::new(),
            sim_host,
            tx,
            updates: 0,
            total_updates: 0,
            rate: 0.0,
            redraws: 0,
            total_redraws: 0,
            redraw_rate: 0.0,
            window: Instant::now(),
        }
    }

    fn apply(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Input(e) => self.handle_input(e),
            AppEvent::Data(u) => {
                // Updates still in flight for a page just left are dropped,
                // so its values don't linger in the TUI's dataref panel.
                if self.subscribed.contains(&u.id) {
                    self.values.insert(u.id, u.value);
                }
                self.updates += 1;
                self.total_updates += 1;
            }
            AppEvent::SimUp(sim, updates, host) => self.sim_up(sim, updates, host),
            AppEvent::SimDown => self.sim_down(),
            AppEvent::DeviceUp(device, port) => self.device_up(device, port),
            AppEvent::DeviceDown => self.device_down(),
        }
    }

    /// Adopt a fresh sim session, then re-run the current page so dataref and
    /// command ids are re-resolved and subscriptions re-established (an X-Plane
    /// restart invalidates every previously resolved id).
    fn sim_up(&mut self, sim: Sim, updates: Receiver<Update>, host: String) {
        watch_sim(updates, self.tx.clone());
        self.sim = Some(sim);
        self.dr_ids.clear();
        self.cmd_ids.clear();
        self.values.clear();
        self.subscribed.clear();
        self.sim_status = format!("connected {host}");
        // One-shot: the loaded aircraft for the TUI header. ICAO alone can't
        // separate panel variants (both C172s report "C172"), so the descrip
        // rides along. Won't refresh on a mid-session aircraft change until
        // reconnect.
        self.aircraft = {
            let get = |name| self.sim.as_ref().and_then(|s| s.string_value(name));
            let icao = get("sim/aircraft/view/acf_ICAO").unwrap_or_default();
            let descrip = get("sim/aircraft/view/acf_descrip").unwrap_or_default();
            match (icao.is_empty(), descrip.is_empty()) {
                (false, false) => format!("{icao} \u{b7} {descrip}"),
                _ => icao + &descrip,
            }
        };
        self.pending_page = Some(self.current_page.clone());
        if self.mirror.is_none() {
            println!("sim: Web API connected at {host}");
        }
        self.log_line("sim connected".to_string());
    }

    /// Adopt a (re)plugged deck: wire its reader in, restore brightness, and
    /// reload the current page so LEDs and every surface repaint.
    fn device_up(&mut self, mut device: LoupedeckLive, port: String) {
        match device.reader() {
            Ok(r) => watch_device(r, self.tx.clone()),
            Err(e) => {
                if self.mirror.is_none() {
                    eprintln!("device: reader failed ({e}); retrying");
                }
                spawn_device_connector(self.tx.clone());
                return;
            }
        }
        let _ = device.set_brightness(self.profile.brightness);
        self.device = Some(device);
        self.device_status = format!("connected {port}");
        self.pending_page = Some(self.current_page.clone());
        if self.mirror.is_none() {
            println!("device: connected at {port}");
        }
        self.log_line("device connected".to_string());
    }

    /// The deck was unplugged: drop the handle and start reconnecting.
    fn device_down(&mut self) {
        self.device = None;
        self.reset_inputs();
        self.device_status = "reconnecting".to_string();
        spawn_device_connector(self.tx.clone());
        if self.mirror.is_none() {
            eprintln!("device: connection lost; reconnecting");
        }
        self.log_line("device lost".to_string());
    }

    /// Forget all held-input state. An unplugged deck never sends its
    /// releases: without this the first touch after a replug isn't a rising
    /// edge (swallowed), and a held `hold` command would stay active.
    fn reset_inputs(&mut self) {
        for i in 0..12 {
            if let Some(command) = self.key_hold[i].take() {
                self.end_command(&command);
            }
        }
        self.key_pressed = [false; 12];
        self.key_down = [None; 12];
        self.enc_pressed = [false; 6];
        self.enc_target = [None; 6];
        self.side_touched = [false; 6];
        self.btn_pressed = [false; 8];
    }

    fn end_command(&mut self, command: &str) {
        if let Some(id) = self.command_id(command) {
            if let Some(s) = self.sim.as_ref() {
                s.end_command(id);
            }
        }
    }

    /// The sim WebSocket died: blank the stale values and start reconnecting.
    fn sim_down(&mut self) {
        self.sim = None;
        self.enc_target = [None; 6];
        self.values.clear();
        self.subscribed.clear();
        self.aircraft.clear();
        self.sim_status = format!("reconnecting {}", self.sim_host);
        spawn_sim_connector(self.sim_host.clone(), self.profile.sim.port, self.tx.clone());
        if self.mirror.is_none() {
            eprintln!("sim: connection lost; reconnecting");
        }
        self.log_line("sim lost".to_string());
    }

    fn handle_input(&mut self, e: Event) {
        // Expire before a turn can renew a stale selection or a push can flip it.
        self.clear_stale_selection();
        self.log_event(e);
        match e {
            Event::Key { index, pressed } => self.handle_key(index, pressed),
            Event::EncoderTurn { index, clockwise } => {
                // Turning is activity: keep the field selection alive.
                if let Some((_, at)) = &mut self.enc_sel[index as usize] {
                    *at = Instant::now();
                }
                if let Some(a) = self.encoder_turn_action(index, clockwise) {
                    self.execute(a);
                }
            }
            // Knob push: on a stepped encoder it toggles fine/coarse (the
            // swap lives on the radio tile); otherwise it's the press action.
            Event::EncoderPress { index, pressed } => {
                if self.edge(index as usize, pressed, Input::Enc) {
                    if self.encoder_is_stepped(index) {
                        self.toggle_step(index);
                    } else if let Some(a) = self.encoder_press_action(index) {
                        self.execute(a);
                    }
                }
            }
            // A side-cell touch has the same action as the knob push.
            Event::SideTouch { index, pressed } => {
                let i = index as usize;
                let rising = pressed && !self.side_touched[i];
                self.side_touched[i] = pressed;
                if !rising {
                    return;
                }
                if self.encoder_is_stepped(index) {
                    self.toggle_step(index);
                } else if let Some(a) = self.encoder_press_action(index) {
                    self.execute(a);
                }
            }
            Event::Button { index, pressed } => {
                if self.edge(index as usize, pressed, Input::Btn) {
                    if let Some(a) = self.led_action(index) {
                        self.execute(a);
                    }
                }
            }
        }
    }

    /// Track press state; return true only on a not-pressed -> pressed transition.
    fn edge(&mut self, i: usize, pressed: bool, kind: Input) -> bool {
        let state = match kind {
            Input::Enc => &mut self.enc_pressed[i],
            Input::Btn => &mut self.btn_pressed[i],
        };
        let rising = pressed && !*state;
        *state = pressed;
        rising
    }

    /// A `hold` key keeps its command active from touch to release (a starter
    /// cranking while held). A key with a `long_press` can't be disambiguated
    /// until release: short taps fire `press`, holds past the threshold fire
    /// `long_press`. A key with only a `press` fires instantly on touch.
    fn handle_key(&mut self, index: u8, pressed: bool) {
        let i = index as usize;
        let was = self.key_pressed[i];
        self.key_pressed[i] = pressed;
        if pressed && !was {
            if let Some(Action::Command { command }) = self.hold_action(index) {
                if let Some(id) = self.command_id(&command) {
                    if let Some(s) = self.sim.as_ref() {
                        s.begin_command(id);
                    }
                }
                self.key_hold[i] = Some(command);
            } else if self.page().keys.get(&index).is_some_and(|k| k.long_press.is_some()) {
                self.key_down[i] = Some(Instant::now());
            } else if let Some(a) = self.key_action(index) {
                if self.key_tune(index).is_some() {
                    self.haptic(Haptic::Medium); // swap landed
                }
                self.execute(a);
            }
        } else if !pressed && was {
            if let Some(command) = self.key_hold[i].take() {
                self.end_command(&command);
            } else if let Some(at) = self.key_down[i].take() {
                // Navigation may already be queued in this burst. Don't fire
                // an old binding while waiting for load_page.
                if matches!(self.pending_page.as_deref(), Some(p) if p != self.current_page) {
                    return;
                }
                let long = at.elapsed() >= LONG_PRESS;
                let action = if long {
                    self.long_press_action(index)
                } else {
                    self.key_action(index)
                };
                if let Some(a) = action {
                    if self.key_tune(index).is_some() {
                        // Felt feedback on the radio tile: a tick for the
                        // swap, a firmer confirm for the long-press (guard).
                        self.haptic(if long { Haptic::Buzz } else { Haptic::Medium });
                    }
                    self.execute(a);
                }
            }
        }
    }

    /// Toggle an encoder between fine and coarse and stamp the change for
    /// the inactivity timeout (idle coarse falls back to fine). The haptic
    /// sweep tells your fingers which way the step went: rising = coarse,
    /// falling = fine.
    fn toggle_step(&mut self, enc: u8) {
        let coarse = matches!(self.enc_sel[enc as usize], Some((true, _)));
        self.enc_sel[enc as usize] = Some((!coarse, Instant::now()));
        self.haptic(if coarse { Haptic::DescendFast } else { Haptic::AscendFast });
    }

    /// Fire a haptic pattern on the deck, if one is attached.
    fn haptic(&mut self, pattern: Haptic) {
        if let Some(d) = self.device.as_mut() {
            let _ = d.vibrate(pattern);
        }
    }

    /// The encoder this key is a tuning face for, if it has a `tune` binding.
    fn key_tune(&self, index: u8) -> Option<u8> {
        let t = self.page().keys.get(&index)?.tune.as_ref()?;
        t.strip_prefix('e')?.parse().ok()
    }

    /// Revert each inactive encoder to fine tuning independently.
    fn clear_stale_selection(&mut self) {
        for slot in &mut self.enc_sel {
            if matches!(*slot, Some((_, at)) if at.elapsed() >= SELECT_TIMEOUT) {
                *slot = None;
            }
        }
    }

    // --- Action lookup on the current page (cloned out to free the borrow) ---

    fn key_action(&self, index: u8) -> Option<Action> {
        self.resolve_toggle(index, self.page().keys.get(&index)?.press.clone()?)
    }
    fn long_press_action(&self, index: u8) -> Option<Action> {
        self.resolve_toggle(index, self.page().keys.get(&index)?.long_press.clone()?)
    }

    /// Turn an `on`/`off` toggle into the command for the key's current
    /// state: `off` while its lamp reads lit (the same >= 0.5 test the
    /// annunciator draws with), `on` otherwise. No reading yet -> no action,
    /// rather than guess the switch's state.
    fn resolve_toggle(&self, index: u8, action: Action) -> Option<Action> {
        let Action::Toggle { on, off } = action else {
            return Some(action);
        };
        let draw = self.page().keys.get(&index)?.draw.as_ref()?;
        let lit = self.value_number(draw)? >= 0.5;
        Some(Action::Command { command: if lit { off } else { on } })
    }
    fn hold_action(&self, index: u8) -> Option<Action> {
        self.page().keys.get(&index)?.hold.clone()
    }
    fn encoder(&self, index: u8) -> Option<&Encoder> {
        self.eff_encoders.get(index as usize)?.as_ref()
    }
    fn led(&self, index: u8) -> Option<&Led> {
        self.eff_leds.get(index as usize)?.as_ref()
    }

    /// Whether this encoder has coarse turn bindings (a fine/coarse toggle).
    fn encoder_is_stepped(&self, index: u8) -> bool {
        self.encoder(index)
            .is_some_and(|e| e.turn_cw_coarse.is_some() || e.turn_ccw_coarse.is_some())
    }

    fn encoder_turn_action(&self, index: u8, cw: bool) -> Option<Action> {
        let e = self.encoder(index)?;
        if let Some(a) = e.adjust {
            let dataref = e.draw.as_ref()?.value.as_ref()?.clone();
            let actual = self.raw_number(&dataref)?;
            if !(a.min..=a.max).contains(&actual) {
                return None;
            }
            // Several detents can arrive before X-Plane's next update.
            // After a pause, always resume from the simulator's setting.
            let from = self.enc_target[index as usize]
                .filter(|(_, at)| at.elapsed() < Duration::from_millis(300))
                .map_or(actual, |(v, _)| v);
            let value = (from + if cw { a.step } else { -a.step }).clamp(a.min, a.max);
            if value == from {
                return None;
            }
            return Some(Action::SetDataref { dataref, value });
        }
        let (fine, coarse) = if cw {
            (&e.turn_cw, &e.turn_cw_coarse)
        } else {
            (&e.turn_ccw, &e.turn_ccw_coarse)
        };
        if matches!(self.enc_sel[index as usize], Some((true, _))) {
            coarse.clone().or_else(|| fine.clone())
        } else {
            fine.clone()
        }
    }
    fn encoder_press_action(&self, index: u8) -> Option<Action> {
        self.encoder(index)?.press.clone()
    }
    fn led_action(&self, index: u8) -> Option<Action> {
        self.led(index)?.press.clone()
    }

    fn execute(&mut self, action: Action) {
        match action {
            Action::Command { command } => {
                if let Some(id) = self.command_id(&command) {
                    if let Some(s) = self.sim.as_ref() {
                        s.run_command(id);
                    }
                }
            }
            Action::SetDataref { dataref, value } => {
                // A tile preset (e.g. wiper OFF) and a knob can change the
                // same setting before the simulator echoes either request.
                for (encoder, target) in self.eff_encoders.iter().zip(&mut self.enc_target) {
                    let Some(e) = encoder else { continue };
                    if e.adjust.is_some() && e.draw.as_ref().and_then(|d| d.value.as_ref()) == Some(&dataref) {
                        *target = Some((value, Instant::now()));
                    }
                }
                let (name, index) = sim::split_ref(&dataref);
                if let Some(id) = self.dataref_id(name) {
                    if let Some(s) = self.sim.as_ref() {
                        s.set_dataref(id, index, value);
                    }
                }
            }
            Action::Page { page } => self.pending_page = Some(page),
            // Resolved to a command by `resolve_toggle` before it gets here
            // (validation keeps toggles on keys, which always resolve).
            Action::Toggle { .. } => {}
        }
    }

    // --- Page loading: resolve ids, subscribe, set LEDs, full redraw ---

    fn load_page(&mut self, name: &str) {
        if !self.profile.pages.contains_key(name) {
            eprintln!("page `{name}` not found; ignoring");
            return;
        }
        if name != self.current_page {
            // Cancel deferred taps and long presses from the old page. Keep
            // physical edges and active hold commands until their releases.
            self.key_down.fill(None);
        }
        self.current_page = name.to_string();
        // Fresh page, fresh fields: never inherit a stale selection.
        self.enc_sel = [None; 6];
        self.enc_target = [None; 6];
        self.last_keys = Default::default();
        self.last_strips = Default::default();

        // Merge inherited defaults with this page's encoders/leds (page wins per id).
        let page = &self.profile.pages[name];
        self.eff_encoders = merge(&self.profile.encoders, &page.encoders, 'e');
        self.eff_leds = merge(&self.profile.leds, &page.leds, 'b');

        self.sync_subscriptions();

        // Static LED colors.
        for b in 0..8u8 {
            if let Some(rgb) = self.led(b).and_then(|l| l.color.as_deref()).and_then(render::parse_color) {
                self.dev_set_color(b, rgb);
            }
        }

        // Full redraw (the caches were just cleared).
        self.redraw_changed();
    }

    /// Resolve every dataref the page displays; subscribe the newcomers and
    /// drop the ones only the previous page showed, so hidden pages stop
    /// streaming. Shared refs keep their subscription and value. Names that
    /// don't resolve yet (X-Plane still loading) mark the page for
    /// `retry_unresolved`.
    fn sync_subscriptions(&mut self) {
        let started = Instant::now();
        let mut ids = Vec::new();
        let mut unresolved = false;
        for r in self.page_value_refs() {
            let (n, _) = sim::split_ref(&r);
            // Past the budget, only cached ids — every displayed ref must
            // still reach `ids`, or a shared one would be unsubscribed.
            let id = if started.elapsed() < RESOLVE_BUDGET {
                self.dataref_id(n)
            } else {
                self.dr_ids.get(n).copied()
            };
            match id {
                Some(id) if !ids.contains(&id) => ids.push(id),
                Some(_) => {}
                None => unresolved = true,
            }
        }
        self.unresolved_at = unresolved.then(Instant::now);
        if let Some(s) = self.sim.as_ref() {
            let gone: Vec<i64> = self.subscribed.iter().filter(|id| !ids.contains(id)).copied().collect();
            let new: Vec<i64> = ids.iter().filter(|id| !self.subscribed.contains(id)).copied().collect();
            s.unsubscribe(&gone);
            s.subscribe(&new);
            self.values.retain(|id, _| ids.contains(id));
            self.subscribed = ids;
        }
    }

    /// Retry the page's unresolved datarefs every `RESOLVE_RETRY`, so values
    /// appear once X-Plane finishes loading — without needing a page switch.
    fn retry_unresolved(&mut self) {
        if self.sim.is_some() && self.unresolved_at.is_some_and(|t| t.elapsed() >= RESOLVE_RETRY) {
            self.sync_subscriptions();
        }
    }

    /// Recompute every surface, write only those that changed, then refresh
    /// the screen once for the whole burst.
    fn redraw_changed(&mut self) {
        // Sim traffic can prevent idle ticks indefinitely.
        self.clear_stale_selection();
        for k in 0..12u8 {
            self.render_key(k);
        }
        self.render_strip(0);
        self.render_strip(1);
        if std::mem::take(&mut self.unrefreshed) {
            if let Some(d) = self.device.as_mut() {
                let _ = d.refresh();
            }
        }
    }

    /// Resolve what key `index` shows right now.
    fn tile(&self, index: u8) -> Tile {
        let Some(key) = self.page().keys.get(&index) else { return Tile::Blank };
        // No draw: blank, so leftovers from a prior page (e.g. the index
        // menu's icons) don't linger after a page switch.
        let Some(draw) = key.draw.as_ref() else { return Tile::Blank };
        let mut style = style_for(draw);
        style.cue = if key.hold.is_some() {
            Some(Cue::Hold)
        } else if key.long_press.is_some() && draw.standby.is_none() {
            Some(Cue::LongPress)
        } else if matches!(key.press, Some(Action::Page { .. })) && draw.icon.is_none() {
            Some(Cue::Page)
        } else {
            None
        };
        // A tuning face always highlights the digit group its encoder is
        // driving: the fraction (fine) by default, the integer group while
        // coarse is selected — the knob's target is never a mystery.
        if let Some(enc) = self.key_tune(index) {
            style.hl = Some(match self.enc_sel[enc as usize] {
                Some((true, _)) => render::HlField::Int,
                _ => render::HlField::Frac,
            });
        }

        if let Some(glyph) = draw.icon.as_deref().and_then(render::icon_glyph) {
            return Tile::Icon { glyph, label: draw.text.clone(), style };
        }

        // Annunciator: lit_color present -> on/off rendering driven by the value.
        if let Some(color) = draw.lit_color.as_deref().and_then(render::parse_color) {
            let lit = self.value_number(draw).is_some_and(|v| v >= 0.5);
            return Tile::Annunciator { label: draw.text.clone().unwrap_or_default(), lit, color, style };
        }

        // Bar gauge: one or two vertical tanks (e.g. fuel L/R) with readouts,
        // banded green/amber/red against `low`; gray dashes while no data.
        if let Some(specs) = &draw.bars {
            let max = draw.max.unwrap_or(1.0);
            let low = draw.low.unwrap_or(f64::NEG_INFINITY);
            let bars = specs
                .iter()
                .map(|spec| {
                    let tag = spec.tag.as_ref().and_then(|t| t.chars().next());
                    match self.ref_number(&spec.value, draw) {
                        Some(v) => render::Bar {
                            tag,
                            // Quantized so sub-pixel value jitter doesn't force redraws.
                            frac: ((v / max) as f32 * 64.0).round() / 64.0,
                            text: format_value(draw.format.as_deref().unwrap_or("{}"), v),
                            color: if v < low / 2.0 {
                                render::BAND_RED
                            } else if v < low {
                                render::BAND_AMBER
                            } else {
                                render::BAND_GREEN
                            },
                        },
                        None => render::Bar {
                            tag,
                            frac: 0.0,
                            text: "---".to_string(),
                            color: render::BAND_GRAY,
                        },
                    }
                })
                .collect();
            return Tile::Bars { label: draw.text.clone(), bars, style };
        }

        // Radio tile: standby (white, top) over active (green, bottom); the
        // tuning-field highlight rides the standby line.
        if let Some(stby_ref) = &draw.standby {
            let fmt = draw.format.as_deref().unwrap_or("{}");
            let stby = self.ref_number(stby_ref, draw).map(|v| format_value(fmt, v));
            return Tile::Radio { stby, act: self.value_text(draw), style };
        }

        // A value-bound key with no data yet shows dashes;
        // only keys with no binding at all render as label buttons.
        let value = self
            .value_text(draw)
            .or_else(|| draw.value.as_ref().map(|_| "---".to_string()));
        // Label-only keys distinguish active controls from the current tab.
        style.pressable = key.press.is_some() || key.long_press.is_some() || key.hold.is_some();
        // Only buttons render press state, so value tiles don't redraw on taps.
        style.pressed = value.is_none() && self.key_pressed[index as usize];
        Tile::Text { label: draw.text.clone(), value, style }
    }

    fn render_key(&mut self, index: u8) {
        let tile = self.tile(index);
        let slot = index as usize;
        if self.last_keys[slot].as_ref() == Some(&tile) {
            return;
        }
        let buf = self.key_pixels(&tile);
        if self.dev_write(|d| d.draw_key(index, &buf)) {
            self.last_keys[slot] = Some(tile);
        }
    }

    fn key_pixels(&self, tile: &Tile) -> Vec<u8> {
        let r = &self.renderer;
        match tile {
            Tile::Blank => r.key(None, None, &Style::default()),
            Tile::Icon { glyph, label, style } => r.icon_key(*glyph, label.as_deref(), style),
            Tile::Annunciator { label, lit, color, style } => {
                r.annunciator(label, *lit, *color, style)
            }
            Tile::Bars { label, bars, style } => r.bar_key(label.as_deref(), bars, style),
            Tile::Radio { stby, act, style } => r.radio_key(stby.as_deref(), act.as_deref(), style),
            Tile::Text { label, value, style } => r.key(label.as_deref(), value.as_deref(), style),
        }
    }

    fn strip_cells(&self, side: usize) -> Strip {
        std::array::from_fn(|i| self.enc_cell((side * 3 + i) as u8))
    }

    /// Redraw side strip 0 (left, e0..e2) or 1 (right, e3..e5) if its cells changed.
    fn render_strip(&mut self, side: usize) {
        let cells = self.strip_cells(side);
        if self.last_strips[side].as_ref() == Some(&cells) {
            return;
        }
        let buf = self.renderer.side_strip(&cells, &Style::default());
        if self.dev_write(|d| if side == 0 { d.draw_left(&buf) } else { d.draw_right(&buf) }) {
            self.last_strips[side] = Some(cells);
        }
    }

    /// Write one framebuffer (a no-op success without hardware); the screen
    /// refresh follows once per burst in `redraw_changed`. Counts toward the
    /// redraw meter: it's only reached after the change-tracking cache
    /// misses, so it equals the work actually pushed.
    fn dev_write(&mut self, write: impl FnOnce(&mut LoupedeckLive) -> std::io::Result<()>) -> bool {
        self.redraws += 1;
        self.total_redraws += 1;
        self.unrefreshed = true;
        self.device.as_mut().is_none_or(|d| write(d).is_ok())
    }
    fn dev_set_color(&mut self, index: u8, rgb: [u8; 3]) {
        if let Some(d) = self.device.as_mut() {
            let _ = d.set_button_color(index, rgb);
        }
    }

    fn enc_cell(&self, index: u8) -> Option<(String, String)> {
        let draw = self.encoder(index)?.draw.as_ref()?;
        let mut label = draw.text.clone().unwrap_or_default();
        // Same rule as keys: bound but no data yet -> dashes, unbound -> blank.
        let mut value = self
            .value_text(draw)
            .or_else(|| draw.value.as_ref().map(|_| "---".to_string()))
            .unwrap_or_default();
        // Stepped knobs show FINE or COARSE on the strip. With a value
        // already displayed, mark the label with » for coarse instead.
        let coarse = matches!(self.enc_sel[index as usize], Some((true, _)));
        if self.encoder_is_stepped(index) && value.is_empty() {
            value = if coarse { render::STEP_COARSE } else { render::STEP_FINE }.to_string();
        } else if coarse {
            label.push_str(COARSE_MARK);
        }
        Some((label, value))
    }

    /// The raw `value` dataref reading, scaled and offset, if data exists.
    fn value_number(&self, draw: &Draw) -> Option<f64> {
        self.ref_number(draw.value.as_ref()?, draw)
    }

    /// Any dataref reading through a draw's scale/offset — bars read several
    /// refs through one draw's transform.
    fn ref_number(&self, vref: &str, draw: &Draw) -> Option<f64> {
        let raw = self.raw_number(vref)?;
        Some(raw * draw.scale.unwrap_or(1.0) + draw.offset.unwrap_or(0.0))
    }

    fn raw_number(&self, vref: &str) -> Option<f64> {
        let (name, index) = sim::split_ref(vref);
        self.reading(name)?.scalar(index)
    }

    fn reading(&self, name: &str) -> Option<&DataValue> {
        self.values.get(self.dr_ids.get(name)?)
    }

    /// The formatted display string for a draw's `value`, if data exists.
    /// Below `dash_below` the readout is dashes, not a number (a PFD floor).
    fn value_text(&self, draw: &Draw) -> Option<String> {
        let mode = format_mode(draw);
        if mode == Some(TOLISS_LEVER_MODE) {
            let DataValue::Array(levers) = self.reading(TOLISS_LEVERS)? else { return None };
            let DataValue::Num(mode) = self.reading(TOLISS_LEVER_MODE)? else { return None };
            return toliss_detent(levers, *mode).map(str::to_owned);
        }
        let v = self.value_number(draw)?;
        if draw.dash_below.is_some_and(|floor| v < floor) {
            return Some("---".to_string());
        }
        if let Some(labels) = &draw.positions {
            // X-Plane reports f32 ratios such as 1/3 for C172 flaps.
            // Allow scaling noise at a stop, never snap a moving selector.
            let stop = v.round();
            if !v.is_finite() || v < 0.0 || (v - stop).abs() > 1e-6 {
                return None;
            }
            return labels.get(stop as usize).cloned();
        }
        let fmt = if mode == Some(MACH_MODE) {
            // The dial may arrive before the mode on a fresh subscription.
            let mach = self.raw_number(MACH_MODE).map_or(v > 0.0 && v < 1.0, |mode| mode >= 0.5);
            if mach { "{:.2}" } else { "{:.0}" }
        } else {
            draw.format.as_deref().unwrap_or("{}")
        };
        Some(format_value(fmt, v))
    }

    // --- Helpers ---

    fn page(&self) -> &crate::config::Page {
        &self.profile.pages[&self.current_page]
    }

    /// Every dataref reference shown on the current page (keys + encoders).
    fn page_value_refs(&self) -> Vec<String> {
        let keys = self.page().keys.values().filter_map(|k| k.draw.as_ref());
        let encs = self.eff_encoders.iter().flatten().filter_map(|e| e.draw.as_ref());
        keys.chain(encs)
            .flat_map(|d| {
                let bars = d.bars.iter().flatten().map(|b| b.value.clone());
                d.value
                    .clone()
                    .into_iter()
                    .chain(d.standby.clone())
                    .chain(format_mode(d).map(str::to_owned))
                    .chain(bars)
            })
            .collect()
    }

    // Resolution caches hold only successes: a failed lookup (sim away, or
    // X-Plane still loading so the name isn't registered yet) is retried on
    // the next page load or key press instead of blanking for the session.

    fn dataref_id(&mut self, name: &str) -> Option<i64> {
        if let Some(id) = self.dr_ids.get(name) {
            return Some(*id);
        }
        let id = self.sim.as_ref()?.dataref(name)?.id;
        self.dr_ids.insert(name.to_string(), id);
        Some(id)
    }

    fn command_id(&mut self, name: &str) -> Option<i64> {
        if let Some(id) = self.cmd_ids.get(name) {
            return Some(*id);
        }
        let id = self.sim.as_ref()?.command(name)?;
        self.cmd_ids.insert(name.to_string(), id);
        Some(id)
    }

    // --- TUI mirror ---

    fn log_event(&mut self, e: Event) {
        let line = match e {
            Event::Key { index, pressed, .. } => format!("key {index} {}", down(pressed)),
            Event::EncoderTurn { index, clockwise } => {
                format!("e{index} turn {}", if clockwise { "cw" } else { "ccw" })
            }
            Event::EncoderPress { index, pressed } => format!("e{index} push {}", down(pressed)),
            Event::SideTouch { index, pressed } => format!("e{index} cell {}", down(pressed)),
            Event::Button { index, pressed } => format!("b{index} {}", down(pressed)),
        };
        self.log_line(line);
    }

    /// Append to the TUI event log (no-op when no mirror is attached).
    fn log_line(&mut self, line: String) {
        if self.mirror.is_none() {
            return;
        }
        if self.events.len() == EVENT_LOG {
            self.events.pop_front();
        }
        self.events.push_back(line);
    }

    /// Recompute the dataref-update rate once per window has elapsed. The loop
    /// only wakes on events, so the rate naturally reflects active traffic.
    fn update_rate(&mut self) {
        let elapsed = self.window.elapsed();
        if elapsed >= Duration::from_millis(500) {
            let secs = elapsed.as_secs_f64();
            self.rate = self.updates as f64 / secs;
            self.redraw_rate = self.redraws as f64 / secs;
            self.updates = 0;
            self.redraws = 0;
            self.window = Instant::now();
        }
    }

    /// Publish the current visual state to the TUI mirror, if attached.
    fn publish(&self) {
        let Some(mirror) = &self.mirror else { return };
        let mut state = DeckState {
            device: self.device_status.clone(),
            sim: self.sim_status.clone(),
            aircraft: self.aircraft.clone(),
            page: self.current_page.clone(),
            datarefs: self.dataref_views(),
            events: self.events.iter().cloned().collect(),
            rate: self.rate,
            total_updates: self.total_updates,
            redraw_rate: self.redraw_rate,
            total_redraws: self.total_redraws,
            ..Default::default()
        };
        for i in 0..12u8 {
            state.keys[i as usize] = self.key_view(i);
        }
        for i in 0..3u8 {
            state.left[i as usize] = self.enc_cell(i).map(cell).unwrap_or_default();
            state.right[i as usize] = self.enc_cell(i + 3).map(cell).unwrap_or_default();
        }
        for b in 0..8u8 {
            state.leds[b as usize] = self.led_view(b);
        }
        if let Ok(mut guard) = mirror.lock() {
            *guard = state;
        }
    }

    /// The TUI's view of a key, derived from the same `Tile` the deck draws.
    fn key_view(&self, index: u8) -> KeyView {
        let text = |label: String, value: String, style: &Style| KeyView {
            kind: KeyKind::Text,
            label,
            value,
            accent: style.accent,
            ..Default::default()
        };
        match self.tile(index) {
            Tile::Blank => KeyView::default(),
            Tile::Icon { label, style, .. } => KeyView {
                kind: KeyKind::Icon,
                label: label.unwrap_or_default(),
                accent: style.accent,
                ..Default::default()
            },
            Tile::Annunciator { label, lit, color, .. } => KeyView {
                kind: KeyKind::Annunciator { lit },
                label,
                lit_rgb: color,
                ..Default::default()
            },
            // Bars: the tank readouts side by side on the value line.
            Tile::Bars { label, bars, style } => {
                let readouts: Vec<&str> = bars.iter().map(|b| b.text.as_str()).collect();
                text(label.unwrap_or_default(), readouts.join(" "), &style)
            }
            // Radio: standby rides the label slot (top line), active the
            // value slot — same stacking as the device.
            Tile::Radio { stby, act, style } => text(
                stby.unwrap_or_else(|| "---".to_string()),
                act.unwrap_or_else(|| "---".to_string()),
                &style,
            ),
            Tile::Text { label, value, style } => {
                text(label.unwrap_or_default(), value.unwrap_or_default(), &style)
            }
        }
    }

    fn led_view(&self, index: u8) -> LedView {
        let Some(led) = self.led(index) else {
            return LedView::default();
        };
        let rgb = led.color.as_deref().and_then(render::parse_color);
        let target = match &led.press {
            Some(Action::Page { page }) => page.clone(),
            _ => String::new(),
        };
        LedView { on: rgb.is_some(), rgb: rgb.unwrap_or_default(), target }
    }

    /// Resolved datarefs and their current formatted values, for display.
    fn dataref_views(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for (name, id) in &self.dr_ids {
            if let Some(v) = self.values.get(id).and_then(|value| value.scalar(None)) {
                out.push((name.clone(), format!("{v:.2}")));
            }
        }
        out.sort();
        out
    }
}

fn down(pressed: bool) -> &'static str {
    if pressed {
        "down"
    } else {
        "up"
    }
}

fn cell((label, value): (String, String)) -> Cell {
    Cell { label, value }
}

enum Input {
    Enc,
    Btn,
}

/// Merge inherited defaults with page overrides (page wins per id) into a
/// slot per hardware index (`e0..e5` / `b0..b7`; ids were validated at load).
fn merge<T: Clone, const N: usize>(
    defaults: &std::collections::BTreeMap<String, T>,
    page: &std::collections::BTreeMap<String, T>,
    prefix: char,
) -> [Option<T>; N] {
    let mut out = std::array::from_fn(|_| None);
    for (id, v) in defaults.iter().chain(page) {
        if let Some(slot) = id.strip_prefix(prefix).and_then(|n| n.parse::<usize>().ok()) {
            if slot < N {
                out[slot] = Some(v.clone());
            }
        }
    }
    out
}

/// Extra dataref needed to interpret a default readout. Indexed lever
/// readings and explicit formats still give ordinary numeric values.
fn format_mode(draw: &Draw) -> Option<&'static str> {
    if draw.positions.is_some() {
        return None;
    }
    match (draw.value.as_deref(), draw.format.as_deref()) {
        (Some(SPEED_DIAL), None) => Some(MACH_MODE),
        (Some(TOLISS_LEVERS), None) => Some(TOLISS_LEVER_MODE),
        _ => None,
    }
}

/// XFlightCrew's ToLiss STAGE2 probe measured these bands on the virtual
/// levers, independent of joystick calibration. Only slots 0 and 1 are
/// engine levers. The shared mode alone cannot distinguish IDLE from CL.
fn toliss_detent(levers: &[f64], mode: f64) -> Option<&'static str> {
    fn position(v: f64) -> Option<(&'static str, f64)> {
        match v {
            0.0 => Some(("IDLE", 0.0)),
            0.68..=0.71 => Some(("CL", 0.0)),
            0.85..=0.90 => Some(("FLX/MCT", 2.0)),
            1.0 => Some(("TOGA", 3.0)),
            0.0..0.68 => Some(("MAN", 0.0)),
            0.71..1.0 => Some(("MAN", 1.0)),
            _ => None,
        }
    }

    let &[left, right, ..] = levers else { return None };
    let (label, expected) = position(left)?;
    let other = position(right)?;
    if !matches!(mode, 0.0 | 1.0 | 2.0 | 3.0) {
        return None;
    }
    if (label, expected) != other {
        return Some("SPLIT");
    }
    // Position and mode can arrive in separate updates. Blank until they agree.
    (mode == expected).then_some(label)
}

fn style_for(draw: &Draw) -> Style {
    let mut s = Style::default();
    if let Some(rgb) = draw.text_color.as_deref().and_then(render::parse_color) {
        s.label_color = rgb;
        s.value_color = rgb;
    }
    if let Some(rgb) = draw.bg_color.as_deref().and_then(render::parse_color) {
        s.bg_color = rgb;
    }
    s.accent = draw.accent.as_deref().and_then(render::parse_color);
    s
}

/// Apply a minimal format string to a number. Supports a single `{...}`
/// placeholder with optional precision (`{:.0}`, `{:.1}`), plus literals
/// around it (`"{:.0} ft"`, `"{:.0}%"`). Anything else prints the bare number.
fn format_value(fmt: &str, v: f64) -> String {
    let (Some(a), Some(b)) = (fmt.find('{'), fmt.find('}')) else {
        return fmt.to_string();
    };
    let spec = &fmt[a + 1..b];
    let mut num = if let Some(dot) = spec.find('.') {
        match spec[dot + 1..].trim_end_matches('f').parse::<usize>() {
            Ok(p) => format!("{v:.p$}"),
            Err(_) => bare(v),
        }
    } else {
        bare(v)
    };
    // A value jittering a hair below zero rounds to "-0", making idle gauges
    // flap between 0 and -0; drop the sign when no significant digit survived.
    if num.starts_with('-') && !num.bytes().any(|b| b.is_ascii_digit() && b != b'0') {
        num.remove(0);
    }
    format!("{}{num}{}", &fmt[..a], &fmt[b + 1..])
}

/// A whole number prints without a decimal point; otherwise default float.
fn bare(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(yaml: &str) -> App {
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        App::new(
            profile,
            Renderer::new().unwrap(),
            None,
            "test".into(),
            None,
            "test".into(),
            tx,
        )
    }

    const A320: &str = include_str!("../examples/toliss-a320neo.yaml");
    const B738: &str = include_str!("../examples/boeing-737-800.yaml");
    const SF50: &str = include_str!("../examples/cirrus-sf50.yaml");

    const AIRCRAFT: &[&str] = &[
        A320,
        include_str!("../examples/beechcraft-baron-58.yaml"),
        B738,
        include_str!("../examples/cessna-172.yaml"),
        SF50,
        include_str!("../examples/cirrus-sr22.yaml"),
        include_str!("../examples/lancair-evolution.yaml"),
        include_str!("../examples/robin-dr401.yaml"),
    ];

    #[test]
    fn aircraft_directory_matches_round_buttons() {
        let pages = [
            "index", "pfi", "switches_master", "ap", "radios", "engine", "systems", "transponder",
        ];
        for yaml in AIRCRAFT {
            let mut app = test_app(yaml);
            let id = app.profile.aircraft.clone().unwrap();
            assert_eq!(app.profile.home, "pfi", "{id}");
            app.load_page("index");
            for (i, page) in pages.into_iter().enumerate() {
                let button = i as u8;
                if i > 0 {
                    assert_eq!(app.led_view(button).target, page, "{id} b{i}");
                    app.handle_key(button - 1, true);
                    app.handle_key(button - 1, false);
                    assert_eq!(app.pending_page.take().as_deref(), Some(page), "{id}");
                }
                app.load_page(page);
                assert_eq!(app.led_view(button).rgb, [255; 3], "{id} {page}");
                if i > 0 {
                    app.handle_input(Event::Button { index: 0, pressed: true });
                    app.handle_input(Event::Button { index: 0, pressed: false });
                    assert_eq!(app.pending_page.take().as_deref(), Some("index"), "{id}");
                    app.load_page("index");
                }
            }
        }
    }

    #[test]
    fn flight_tiles_navigate_without_operating_the_aircraft() {
        for yaml in AIRCRAFT {
            let mut app = test_app(yaml);
            app.load_page("pfi");
            for index in 0..8 {
                app.handle_key(index, true);
                app.handle_key(index, false);
                let destination = if index < 4 { "systems" } else { "ap" };
                assert_eq!(app.pending_page.take().as_deref(), Some(destination));
                if index >= 4 {
                    assert!(matches!(app.tile(index), Tile::Annunciator { style, .. }
                        if style.cue == Some(Cue::Page)));
                }
            }
            for index in [8, 11] {
                assert!(app.key_action(index).is_none());
                assert!(matches!(app.tile(index), Tile::Annunciator { style, .. }
                    if style.cue.is_none()));
            }
        }
    }

    #[test]
    fn ptt_stays_in_place_and_releases_across_pages() {
        for yaml in AIRCRAFT {
            let mut app = test_app(yaml);
            let id = app.profile.aircraft.clone().unwrap();
            let mut pages = vec!["pfi", "ap", "radios"];
            if id != "A20N" {
                pages.push("ap_setup");
            }
            for page in pages {
                for (index, command) in [(9, "xcopilot/ptt"), (10, "xcopilot/radio_ptt")] {
                    app.load_page(page);
                    assert!(matches!(app.tile(index), Tile::Annunciator { style, .. }
                        if style.cue == Some(Cue::Hold)));
                    let draw = app.page().keys[&index].draw.as_ref().unwrap();
                    assert_eq!(draw.value.as_ref().unwrap(), &format!("{command}_active"));
                    app.handle_key(index, true);
                    // On the airliners these same keys can acknowledge alerts.
                    app.load_page("status");
                    assert_eq!(app.key_hold[index as usize].as_deref(), Some(command), "{id} {page}");
                    app.handle_key(index, false);
                    assert!(app.key_hold[index as usize].is_none());
                    assert!(app.pending_page.is_none());
                }
            }
        }
    }

    #[test]
    fn autopilot_setup_and_radio_shortcuts() {
        for yaml in AIRCRAFT {
            let mut app = test_app(yaml);
            app.load_page("ap");
            let knob = app.encoder(0).unwrap();
            assert!(knob.turn_cw.is_none() && knob.turn_ccw.is_none());
            for pressed in [true, false] {
                app.handle_input(Event::EncoderPress { index: 0, pressed });
            }
            assert_eq!(app.pending_page.take().as_deref(), Some("ap_setup"));
            app.load_page("ap_setup");
            app.handle_input(Event::Button { index: 3, pressed: true });
            assert_eq!(app.pending_page.take().as_deref(), Some("ap"));

            app.load_page("radios");
            for (tile, knob) in [(0, 0), (4, 1), (3, 3), (7, 4)] {
                assert_eq!(app.key_tune(tile), Some(knob));
                assert!(app.encoder_is_stepped(knob));
            }
            let a320 = app.profile.aircraft.as_deref() == Some("A20N");
            let target = if a320 { "squawk" } else { "transponder" };
            assert!(matches!(app.key_action(11), Some(Action::Page { page }) if page == target));
        }
    }

    #[test]
    fn a320_fcu_mode_commands() {
        let mut app = test_app(A320);
        app.load_page("ap");
        assert!(matches!(app.key_action(5), Some(Action::Command { command })
            if command == "toliss_airbus/ap1_push"));
        assert!(matches!(app.tile(5), Tile::Annunciator { style, .. } if style.cue.is_none()));
        assert!(matches!(app.key_action(0), Some(Action::Command { command })
            if command == "AirbusFBW/ATHRbutton"));
        app.load_page("ap_setup");
        assert!(matches!(app.key_action(8), Some(Action::Command { command })
            if command == "AirbusFBW/EXPEDbutton"));
        assert_eq!(app.enc_cell(0).unwrap().0, "inHg");
    }

    #[test]
    fn jet_speed_dials_round_knots_and_keep_mach_hundredths() {
        for yaml in [A320, B738, SF50] {
            let mut app = test_app(yaml);
            app.load_page("pfi");
            let refs = app.page_value_refs();
            assert!(refs.iter().any(|r| r == SPEED_DIAL));
            assert!(refs.iter().any(|r| r == MACH_MODE));
            app.dr_ids.insert(SPEED_DIAL.into(), 1);
            app.dr_ids.insert(MACH_MODE.into(), 2);
            assert_eq!(app.enc_cell(5).unwrap().1, "---");
            for (mode, speed, display) in [
                (None, 151.45656, "151"),
                (None, 0.77999997, "0.78"),
                (Some(0.0), 151.45656, "151"),
                (Some(0.0), 151.65, "152"),
                (Some(1.0), 0.77999997, "0.78"),
                (Some(1.0), 0.8, "0.80"),
                (Some(1.0), 1.0, "1.00"),
                (Some(0.0), 1.0, "1"),
            ] {
                if let Some(m) = mode {
                    app.values.insert(2, DataValue::Num(m));
                }
                app.values.insert(1, DataValue::Num(speed));
                assert_eq!(app.enc_cell(5).unwrap().1, display);
                assert_eq!(app.values[&1].scalar(None), Some(speed));
            }
            app.load_page("radios");
            assert!(!app.page_value_refs().iter().any(|r| r == MACH_MODE));
        }
    }

    #[test]
    fn explicit_speed_format_does_not_need_a_mode_subscription() {
        let mut app = test_app(&format!(r#"
home: main
pages:
  main:
    keys:
      0: {{ draw: {{ value: {SPEED_DIAL}, format: "{{:.1}} kt" }} }}
"#));
        app.load_page("main");
        assert_eq!(app.page_value_refs(), [SPEED_DIAL]);
        app.dr_ids.insert(SPEED_DIAL.into(), 1);
        app.values.insert(1, DataValue::Num(151.45656));
        assert_eq!(app.key_view(0).value, "151.5 kt");
    }

    #[test]
    fn a320_selector_labels_follow_the_aircraft_switches() {
        let mut app = test_app(A320);
        let cases: &[(&str, u8, &str, &[&str])] = &[
            ("switches_lights", 0, "AirbusFBW/OHPLightSwitches[4]", &["RETRACT", "OFF", "ON"]),
            ("switches_lights", 1, "AirbusFBW/OHPLightSwitches[5]", &["RETRACT", "OFF", "ON"]),
            ("switches_lights", 2, "AirbusFBW/OHPLightSwitches[3]", &["OFF", "TAXI", "T.O."]),
            ("switches_lights", 3, "AirbusFBW/OHPLightSwitches[2]", &["OFF", "SET 1", "SET 2"]),
            ("switches_lights", 4, "AirbusFBW/OHPLightSwitches[7]", &["OFF", "AUTO", "ON"]),
            ("switches_lights", 7, "ckpt/oh/nosmoking/anim", &["OFF", "AUTO", "ON"]),
            ("switches_master", 5, "AirbusFBW/ADIRUSwitchArray[0]", &["OFF", "NAV", "ATT"]),
            ("switches_master", 6, "AirbusFBW/ADIRUSwitchArray[2]", &["OFF", "NAV", "ATT"]),
            ("switches_master", 7, "AirbusFBW/ADIRUSwitchArray[1]", &["OFF", "NAV", "ATT"]),
            ("engine", 8, "AirbusFBW/ENGModeSwitch", &["CRANK", "NORM", "IGN/START"]),
            ("transponder", 11, "AirbusFBW/XPDRPower", &["STBY", "ALT OFF", "XPDR", "TA ONLY", "TA/RA"]),
            ("ap_setup", 3, "AirbusFBW/ALT100_1000", &["100 ft", "1000 ft"]),
        ];
        for &(page, key, source, labels) in cases {
            app.load_page(page);
            app.dr_ids.clear();
            app.values.clear();
            assert_eq!(app.key_view(key).value, "---");
            assert!(app.page_value_refs().iter().any(|r| r == source));
            let (name, index) = sim::split_ref(source);
            app.dr_ids.insert(name.into(), 1);
            for (position, label) in labels.iter().enumerate() {
                let v = position as f64;
                let data = if let Some(i) = index {
                    let mut switches = vec![0.0; 16];
                    switches[i] = v;
                    DataValue::Array(switches)
                } else {
                    DataValue::Num(v)
                };
                app.values.insert(1, data);
                assert_eq!(app.key_view(key).value, *label, "{source} at {v}");
            }
        }
    }

    #[test]
    fn systems_tiles_only_navigate_and_b6_returns_on_every_aircraft() {
        for yaml in AIRCRAFT {
            let mut app = test_app(yaml);
            let id = app.profile.aircraft.clone().unwrap();
            let pressurized = matches!(id.as_str(), "A20N" | "B738" | "EVOT" | "SF50");
            let airliner = matches!(id.as_str(), "A20N" | "B738");
            let mut targets = std::collections::BTreeSet::new();
            for index in 0..12 {
                app.load_page("systems");
                let key = &app.page().keys[&index];
                assert!(key.long_press.is_none() && key.hold.is_none(), "{id} tile {index}");
                app.handle_key(index, true);
                app.handle_key(index, false);
                let dest = app.pending_page.take().expect("every Systems tile opens a page");
                assert!(targets.insert(dest.clone()), "{id} duplicate {dest}");
                match index {
                    0 if airliner => assert_eq!(dest, "efis"),
                    1 => assert_eq!(dest, "flight_controls"),
                    3 => assert_eq!(dest, "status"),
                    4 => assert_eq!(dest, "electrical"),
                    6 => assert_eq!(dest, if airliner { "hydraulics" } else { "fuel" }),
                    7 => assert_eq!(dest, if pressurized { "pressurization" } else { "weather" }),
                    8 => assert!(matches!(dest.as_str(), "ramp" | "switches_ground")),
                    9 => assert_eq!(dest, "doors"),
                    10 if airliner => assert_eq!(dest, "pushback"),
                    11 => assert!(matches!(dest.as_str(), "lighting" | "switches_lights")),
                    _ => {}
                }
                app.load_page(&dest);
                assert_eq!(app.led_view(6).target, "systems", "{id} {dest}");
            }
            assert_eq!(app.profile.pages.contains_key("pushback"), airliner);
            assert_eq!(app.profile.pages.contains_key("pressurization"), pressurized);
        }
    }

    #[test]
    fn aircraft_gear_and_door_controls_require_deliberate_presses() {
        for yaml in AIRCRAFT {
            let mut app = test_app(yaml);
            let id = app.profile.aircraft.clone().unwrap();
            let retractable = !matches!(id.as_str(), "C172" | "SR22" | "DR40");
            app.load_page("flight_controls");
            for (i, direction) in [(0, "down"), (2, "up")] {
                assert!(app.key_action(i).is_none() && app.hold_action(i).is_none());
                let gear = app.long_press_action(i);
                if retractable {
                    assert!(matches!(gear, Some(Action::Command { command })
                        if command == format!("sim/flight_controls/landing_gear_{direction}")), "{id}");
                } else {
                    assert!(gear.is_none(), "{id}");
                }
            }
            for (i, direction) in [(8, "up"), (10, "down")] {
                assert!(matches!(app.hold_action(i), Some(Action::Command { command })
                    if command == format!("sim/flight_controls/pitch_trim_{direction}")), "{id}");
            }
            app.load_page("doors");
            let mut guarded = 0;
            for (&index, key) in &app.page().keys {
                if matches!(key.long_press, Some(Action::Command { .. } | Action::SetDataref { .. })) {
                    assert!(key.press.is_none() && key.hold.is_none(), "{id} door {index}");
                    guarded += 1;
                }
            }
            assert!(guarded >= 2, "{id}");
        }
    }

    #[test]
    fn systems_labels_follow_aircraft_selector_values() {
        for (yaml, panel, key, name, stops) in [
            (B738, "air", 0, "laminar/B738/pressurization/l_pack_pos",
                &[(-1, "OFF"), (0, "AUTO"), (1, "HIGH")][..]),
            (B738, "air", 1, "laminar/B738/pressurization/iso_valve_pos",
                &[(-1, "SHUT"), (0, "AUTO"), (1, "OPEN")]),
            (SF50, "fuel", 7, "sim/cockpit2/fuel/fuel_tank_selector",
                &[(1, "LEFT"), (4, "BOTH"), (3, "RIGHT")]),
            (include_str!("../examples/cirrus-sr22.yaml"), "fuel", 7, "laminar/sr22/fuel_selector_pos",
                &[(0, "OFF"), (1, "LEFT"), (2, "RIGHT"), (3, "OFF")]),
            (include_str!("../examples/beechcraft-baron-58.yaml"), "switches_ground", 2,
                "laminar/b58/fuel_selector_L", &[(0, "OFF"), (1, "ON"), (2, "XFEED")]),
        ] {
            let mut app = test_app(yaml);
            app.load_page(panel);
            app.dr_ids.insert(name.into(), 1);
            for &(value, label) in stops {
                app.values.insert(1, DataValue::Num(value.into()));
                assert_eq!(app.key_view(key).value, label, "{name} at {value}");
            }
        }
    }

    #[test]
    fn c172_flap_stops_allow_float_noise_but_not_transit() {
        let mut app = test_app(include_str!("../examples/cessna-172.yaml"));
        app.load_page("flight_controls");
        app.dr_ids.insert("sim/cockpit2/controls/flap_handle_request_ratio".into(), 1);
        for (ratio, text) in [
            (0.0_f32, "UP"), (1.0 / 3.0, "10"), (2.0 / 3.0, "20"), (1.0, "30"),
            (0.333, "---"), (0.5, "---"), (f32::NAN, "---"),
        ] {
            app.values.insert(1, DataValue::Num(ratio.into()));
            assert_eq!(app.key_view(3).value, text);
        }
    }

    #[test]
    fn a320_systems_directory_only_navigates_and_b6_returns() {
        let mut app = test_app(A320);
        let panels = [
            "efis", "flight_controls", "ecam", "status",
            "electrical", "air", "hydraulics", "pressurization",
            "ramp", "doors", "pushback", "lighting",
        ];
        for (i, page) in panels.into_iter().enumerate() {
            app.load_page("systems");
            app.handle_key(i as u8, true);
            app.handle_key(i as u8, false);
            assert_eq!(app.pending_page.take().as_deref(), Some(page));
        }
        for page in panels.into_iter().chain(["radar", "displays", "wipers", "slides", "ecam_more"]) {
            app.load_page(page);
            assert_eq!(app.led_view(6).rgb, [255; 3], "{page}");
            assert_eq!(app.led_view(6).target, "systems", "{page}");
        }
    }

    #[test]
    fn a320_guarded_commands_require_a_long_press_and_hold_keys_release() {
        let mut app = test_app(A320);
        for (page, key, name) in [
            ("flight_controls", 0, "sim/flight_controls/landing_gear_down"),
            ("flight_controls", 2, "sim/flight_controls/landing_gear_up"),
            ("doors", 9, "toliss_airbus/door_commands/all_to_mode_open"),
            ("slides", 7, "toliss_airbus/door_commands/arm_slides"),
            ("pushback", 4, "BetterPushback/start"),
            ("pushback", 7, "BetterPushback/disconnect"),
        ] {
            app.load_page(page);
            assert!(app.key_action(key).is_none() && app.hold_action(key).is_none());
            assert!(matches!(app.long_press_action(key), Some(Action::Command { command }) if command == name));
        }
        for (page, index, name) in [
            ("flight_controls", 8, "sim/flight_controls/pitch_trim_up"),
            ("flight_controls", 10, "sim/flight_controls/pitch_trim_down"),
            ("pressurization", 5, "AirbusFBW/CabVSUp"),
            ("ecam_more", 0, "AirbusFBW/ECAMAll"),
        ] {
            app.load_page(page);
            app.handle_key(index, true);
            app.load_page("systems");
            assert_eq!(app.key_hold[index as usize].as_deref(), Some(name));
            app.handle_key(index, false);
            assert!(app.key_hold[index as usize].is_none());
            assert!(app.pending_page.is_none());
        }
    }

    #[test]
    fn a320_efis_dials_accumulate_turns_and_only_display_readback() {
        let mut app = test_app(A320);
        app.load_page("efis");
        let range = "AirbusFBW/NDrangeCapt";
        app.dr_ids.insert(range.into(), 1);
        assert!(app.encoder_turn_action(3, true).is_none());
        app.values.insert(1, DataValue::Num(2.0));
        for expected in [3.0, 4.0, 5.0] {
            let action = app.encoder_turn_action(3, true).unwrap();
            assert!(matches!(&action, Action::SetDataref { dataref, value } if dataref == range && *value == expected));
            app.execute(action);
        }
        assert!(app.encoder_turn_action(3, true).is_none());
        assert_eq!(app.enc_cell(3).unwrap().1, "40");
        app.enc_target[3].as_mut().unwrap().1 -= Duration::from_secs(1);
        app.values.insert(1, DataValue::Num(1.0));
        let action = app.encoder_turn_action(3, false).unwrap();
        assert!(matches!(action, Action::SetDataref { value: 0.0, .. }));
        app.execute(action);
        assert!(app.encoder_turn_action(3, false).is_none());
        app.load_page("lighting");
        assert_eq!(app.enc_target, [None; 6]);
    }

    #[test]
    fn a320_wiper_preset_replaces_the_pending_knob_setting() {
        let mut app = test_app(A320);
        app.load_page("wipers");
        app.dr_ids.insert("AirbusFBW/LeftWiperSwitch".into(), 1);
        app.values.insert(1, DataValue::Num(1.0));
        app.handle_input(Event::EncoderTurn { index: 0, clockwise: true });
        assert!(app.encoder_turn_action(0, true).is_none());
        app.handle_key(1, true); // OFF before FAST has echoed back
        app.handle_key(1, false);
        assert!(matches!(app.encoder_turn_action(0, true),
            Some(Action::SetDataref { value: 1.0, .. })));
        assert_eq!(app.enc_cell(0).unwrap().1, "SLOW");
        app.reset_inputs();
        assert_eq!(app.enc_target, [None; 6]);
    }

    #[test]
    fn a320_dimmers_adjust_one_raw_channel_within_limits() {
        let mut app = test_app(A320);
        app.load_page("displays");
        app.dr_ids.insert("AirbusFBW/DUBrightness".into(), 1);
        app.values.insert(1, DataValue::Array(vec![0.02, 0.98]));
        assert_eq!(app.enc_cell(0).unwrap().1, "2%");
        assert!(matches!(app.encoder_turn_action(0, false),
            Some(Action::SetDataref { dataref, value: 0.0 }) if dataref == "AirbusFBW/DUBrightness[0]"));
        assert!(matches!(app.encoder_turn_action(1, true),
            Some(Action::SetDataref { dataref, value: 1.0 }) if dataref == "AirbusFBW/DUBrightness[1]"));
        assert!(app.encoder_turn_action(2, true).is_none());
        app.values.insert(1, DataValue::Array(vec![2.0]));
        assert!(app.encoder_turn_action(0, true).is_none());
    }

    #[test]
    fn a320_flap_selector_only_names_settled_lever_positions() {
        let mut app = test_app(A320);
        app.load_page("status");
        app.dr_ids.insert("AirbusFBW/FlapLeverRatio".into(), 1);
        for (ratio, label) in [
            (0.0, "UP"), (0.25, "1"), (0.5, "2"), (0.75, "3"), (1.0, "FULL"),
            (0.96, "---"), (-0.25, "---"), (1.25, "---"), (f64::NAN, "---"),
        ] {
            app.values.insert(1, DataValue::Num(ratio));
            assert_eq!(app.key_view(8).value, label);
        }
    }

    #[test]
    fn toliss_levers_match_xflightcrew_probes() {
        // STAGE2.md and the profile's CL/FLX bands, plus the approach to
        // idle captured during taxi. No rounding a moving lever into IDLE.
        for (left, right, mode, expected) in [
            (0.0, 0.0, 0.0, "IDLE"),
            (0.026289105, 0.026289105, 0.0, "MAN"),
            (0.05, 0.65, 0.0, "MAN"),
            (0.679, 0.679, 0.0, "MAN"),
            (0.68, 0.71, 0.0, "CL"),
            (0.695, 0.695, 0.0, "CL"),
            (0.85, 0.90, 2.0, "FLX/MCT"),
            (0.875, 0.875, 2.0, "FLX/MCT"),
            (0.95, 0.95, 1.0, "MAN"),
            (1.0, 1.0, 3.0, "TOGA"),
            (0.0, 0.695, 0.0, "SPLIT"),
            (0.695, 0.67, 0.0, "SPLIT"),
            (1.0, 0.875, 3.0, "SPLIT"),
        ] {
            let levers = [left, right, 0.0, 0.0, left];
            assert_eq!(toliss_detent(&levers, mode), Some(expected), "{levers:?} mode {mode}");
        }
    }

    #[test]
    fn toliss_requires_both_levers_and_a_consistent_mode() {
        assert_eq!(toliss_detent(&[0.0], 0.0), None);
        for (ratio, mode) in [
            (-0.1, 0.0), (1.01, 3.0), (f64::NAN, 0.0), (0.0, f64::NAN),
            (0.695, 2.0), (0.875, 1.0), (0.95, 3.0), (1.0, 2.0), (1.0, 4.0),
        ] {
            assert_eq!(toliss_detent(&[ratio, ratio], mode), None);
        }
        assert_eq!(toliss_detent(&[0.0, f64::NAN, 0.0], 0.0), None);
    }

    #[test]
    fn a320_levers_are_read_only_and_follow_both_updates() {
        let mut app = test_app(A320);
        app.load_page("pfi");
        let knob = app.encoder(0).unwrap();
        assert!(knob.turn_cw.is_none() && knob.turn_ccw.is_none() && knob.press.is_none());
        let refs = app.page_value_refs();
        assert!(refs.iter().any(|r| r == TOLISS_LEVERS));
        assert!(refs.iter().any(|r| r == TOLISS_LEVER_MODE));
        app.dr_ids.insert(TOLISS_LEVERS.into(), 1);
        app.dr_ids.insert(TOLISS_LEVER_MODE.into(), 2);
        app.subscribed = vec![1, 2];
        let levers = |v| DataValue::Array(vec![v, v, 0.0, 0.0, v]);
        for (id, value, display) in [
            (1, levers(0.695), "---"),
            (2, DataValue::Num(0.0), "CL"),
            (2, DataValue::Num(2.0), "---"),
            (1, levers(0.875), "FLX/MCT"),
            (1, levers(1.0), "---"),
            (2, DataValue::Num(3.0), "TOGA"),
            (1, DataValue::Num(1.0), "---"),
        ] {
            app.apply(AppEvent::Data(Update { id, value }));
            assert_eq!(app.enc_cell(0).unwrap(), ("LEVERS".into(), display.into()));
        }
        app.load_page("ap");
        assert_eq!(app.enc_cell(0).unwrap().0, "FCU SET");
        assert!(!app.page_value_refs().iter().any(|r| r == TOLISS_LEVERS || r == TOLISS_LEVER_MODE));
    }

    #[test]
    fn a320_knobs_do_not_turn_fcu_on_keypad() {
        let mut app = test_app(A320);
        app.load_page("squawk");
        for index in 0..6 {
            let enc = app.encoder(index).unwrap();
            assert!(enc.turn_cw.is_none() && enc.turn_ccw.is_none());
        }
    }

    /// Full sim session cycle against a fake WebSocket server: connect, receive
    /// an update, lose the server (SimDown), reconnect (SimUp again).
    #[test]
    fn sim_reconnect_cycle() {
        use std::net::TcpListener;
        use tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (conn_tx, conn_rx) = mpsc::channel();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { break };
                // REST probes (plain HTTP GETs) fail the WS handshake and drop.
                if let Ok(ws) = tungstenite::accept(stream) {
                    if conn_tx.send(ws).is_err() {
                        return;
                    }
                }
            }
        });

        let recv = |rx: &Receiver<AppEvent>| rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let (tx, rx) = mpsc::channel::<AppEvent>();
        spawn_sim_connector("127.0.0.1".to_string(), port, tx.clone());

        // First session comes up; hold the handle so the WS thread stays alive.
        let AppEvent::SimUp(_sim, updates, _) = recv(&rx) else { panic!("expected SimUp") };
        watch_sim(updates, tx.clone());
        let mut server_ws = conn_rx.recv_timeout(Duration::from_secs(10)).unwrap();

        // Updates flow through as Data events.
        let text = r#"{"type":"dataref_update_values","data":{"7":1.5}}"#;
        server_ws.send(Message::Text(text.into())).unwrap();
        let AppEvent::Data(up) = recv(&rx) else { panic!("expected Data") };
        assert_eq!(up.id, 7);
        assert_eq!(up.value.scalar(None), Some(1.5));

        // Server drops the connection -> the watcher signals SimDown.
        drop(server_ws);
        let AppEvent::SimDown = recv(&rx) else { panic!("expected SimDown") };

        // A fresh connector (what sim_down spawns) finds the sim again.
        spawn_sim_connector("127.0.0.1".to_string(), port, tx);
        let AppEvent::SimUp(..) = recv(&rx) else { panic!("expected second SimUp") };
    }

    /// The side-cell touch toggles a stepped encoder between fine and coarse
    /// (marked on its cell); on an unstepped encoder it acts as the press.
    /// Page loads reset every encoder to fine.
    #[test]
    fn coarse_fine_toggle() {
        let yaml = r#"
home: main
pages:
  main:
    encoders:
      e0:
        draw: { text: "C1" }
        turn_cw: { page: fine }
        turn_cw_coarse: { page: coarse }
        turn_ccw: { page: fine }
        press: { page: swapped }
      e1:
        turn_cw: { page: fine }
        press: { page: swapped }
  fine: {}
  coarse: {}
  swapped: {}
"#;
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");

        let cw = Event::EncoderTurn { index: 0, clockwise: true };
        let touch = Event::SideTouch { index: 0, pressed: true };
        let release = Event::SideTouch { index: 0, pressed: false };

        // Fine by default: the cell shows the small fine dot.
        app.handle_input(cw);
        assert_eq!(app.pending_page.as_deref(), Some("fine"));
        assert_eq!(app.enc_cell(0).unwrap().1, render::STEP_FINE);

        // Touch the cell: coarse mode, the cell shows the big coarse circle;
        // turns go coarse. The knob push is still the press action.
        app.handle_input(touch);
        app.handle_input(release);
        assert_eq!(app.enc_cell(0).unwrap().1, render::STEP_COARSE);
        app.handle_input(cw);
        assert_eq!(app.pending_page.as_deref(), Some("coarse"));
        // CCW has no coarse binding -> falls back to fine's action.
        app.handle_input(Event::EncoderTurn { index: 0, clockwise: false });
        assert_eq!(app.pending_page.as_deref(), Some("fine"));
        app.handle_input(Event::EncoderPress { index: 1, pressed: true });
        assert_eq!(app.pending_page.as_deref(), Some("swapped"));

        // Touch again: back to fine, back to the dot.
        app.handle_input(touch);
        app.handle_input(release);
        assert_eq!(app.enc_cell(0).unwrap().1, render::STEP_FINE);

        // An unstepped encoder's cell touch is just a bigger press target.
        app.pending_page = None;
        app.handle_input(Event::SideTouch { index: 1, pressed: true });
        assert_eq!(app.pending_page.as_deref(), Some("swapped"));

        // A page load resets any lingering selection.
        app.handle_input(touch);
        app.handle_input(release);
        assert!(app.enc_sel[0].is_some());
        app.load_page("main");
        assert!(app.enc_sel[0].is_none());
    }

    /// Every displayed dataref must reach the subscription list — a radio
    /// tile's `standby` included (missing it renders permanent dashes).
    #[test]
    fn standby_ref_is_subscribed() {
        let yaml = r#"
home: main
pages:
  main:
    keys:
      0: { draw: { standby: sim/r/stby, value: sim/r/act, format: "{:.3}" } }
"#;
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");
        let refs = app.page_value_refs();
        assert!(refs.contains(&"sim/r/stby".to_string()));
        assert!(refs.contains(&"sim/r/act".to_string()));
    }

    /// The simplified radio gestures: a tap anywhere on the tile fires
    /// `press` (the swap); the knob push and the side cell both toggle the
    /// encoder between fine and coarse; long-press still fires `long_press`;
    /// idle coarse falls back to fine.
    #[test]
    fn radio_tile_gestures() {
        let yaml = r#"
home: main
pages:
  main:
    keys:
      0: { draw: { text: STBY }, tune: e0, press: { page: swapped }, long_press: { page: guard } }
    encoders:
      e0:
        turn_cw: { page: fine }
        turn_cw_coarse: { page: coarse }
  fine: {}
  coarse: {}
  guard: {}
  swapped: {}
"#;
        let mut app = test_app(yaml);
        app.load_page("main");
        let cw = Event::EncoderTurn { index: 0, clockwise: true };
        let tap = |app: &mut App| {
            app.handle_input(Event::Key { index: 0, pressed: true });
            app.handle_input(Event::Key { index: 0, pressed: false });
        };

        // Consume each page request as a stand-in for the command it represents.
        app.handle_input(cw);
        assert_eq!(app.pending_page.take().as_deref(), Some("fine"));
        tap(&mut app);
        assert_eq!(app.pending_page.take().as_deref(), Some("swapped"));

        // Knob push toggles to coarse; a second push back to fine.
        app.handle_input(Event::EncoderPress { index: 0, pressed: true });
        app.handle_input(Event::EncoderPress { index: 0, pressed: false });
        app.handle_input(cw);
        assert_eq!(app.pending_page.take().as_deref(), Some("coarse"));
        app.handle_input(Event::EncoderPress { index: 0, pressed: true });
        app.handle_input(Event::EncoderPress { index: 0, pressed: false });
        app.handle_input(cw);
        assert_eq!(app.pending_page.take().as_deref(), Some("fine"));

        // A held tap past the threshold fires long_press, not the swap.
        app.handle_input(Event::Key { index: 0, pressed: true });
        app.key_down[0] = Some(Instant::now() - LONG_PRESS);
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.pending_page.take().as_deref(), Some("guard"));

        // A turn can be the first event after expiry. It mustn't renew
        // the expired coarse selection before choosing the action.
        app.enc_sel[0] = Some((true, Instant::now() - SELECT_TIMEOUT));
        app.apply(AppEvent::Input(cw));
        assert_eq!(app.pending_page.as_deref(), Some("fine"));
        assert!(app.enc_sel[0].is_none());
    }

    #[test]
    fn radio_timeout_during_sim_updates() {
        let mut app = test_app(
            r#"
home: radios
pages:
  radios:
    keys:
      0: { draw: { standby: sim/stby, value: sim/act }, tune: e0 }
    encoders:
      e0: { draw: { text: COM1 }, turn_cw_coarse: { command: sim/coarse } }
      e1: { draw: { text: COM2 }, turn_cw_coarse: { command: sim/coarse2 } }
"#,
        );
        app.load_page("radios");
        app.dr_ids.insert("sim/stby".into(), 7);
        app.subscribed.push(7);
        app.toggle_step(0);
        app.toggle_step(1);
        app.redraw_changed();
        assert_eq!(app.enc_cell(0).unwrap().1, render::STEP_COARSE);

        // Only COM1 is stale. A sim update drives a normal redraw, with
        // no channel timeout and no input to wake the deck.
        app.enc_sel[0] = Some((true, Instant::now() - SELECT_TIMEOUT));
        app.apply(AppEvent::Data(Update {
            id: 7,
            value: DataValue::Num(121.5),
        }));
        app.redraw_changed();
        assert_eq!(app.enc_cell(0).unwrap().1, render::STEP_FINE);
        assert_eq!(app.enc_cell(1).unwrap().1, render::STEP_COARSE);
        let Some(Tile::Radio { style, .. }) = &app.last_keys[0] else {
            panic!("expected radio tile");
        };
        assert_eq!(style.hl, Some(render::HlField::Frac));
    }

    /// Long-press dispatch: a key with a `long_press` arms on touch, then
    /// picks the short or long action by hold duration on release; a key
    /// without one still fires instantly on touch.
    #[test]
    fn long_press_dispatch() {
        let yaml = r#"
home: main
pages:
  main:
    keys:
      0: { draw: { text: GO }, press: { page: short }, long_press: { page: long } }
      1: { draw: { text: NOW }, press: { page: short } }
  short: {}
  long: {}
"#;
        let mut app = test_app(yaml);
        app.load_page("main");

        // Armed on touch, nothing fires yet; a quick release fires `press`.
        app.handle_input(Event::Key { index: 0, pressed: true });
        assert_eq!(app.pending_page, None);
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.pending_page.as_deref(), Some("short"));

        // A same-page reload (e.g. on reconnect) preserves the gesture.
        app.pending_page = None;
        app.handle_input(Event::Key { index: 0, pressed: true });
        app.key_down[0] = Some(Instant::now() - LONG_PRESS);
        app.load_page("main");
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.pending_page.as_deref(), Some("long"));

        // No long_press bound -> fires immediately on touch, as before.
        app.pending_page = None;
        app.handle_input(Event::Key { index: 1, pressed: true });
        assert_eq!(app.pending_page.as_deref(), Some("short"));
        app.handle_input(Event::Key { index: 1, pressed: false });
    }

    #[test]
    fn page_change_cancels_deferred_key_releases() {
        let mut app = test_app(
            r#"
home: pfi
pages:
  pfi:
    keys:
      8: { press: { page: flaps_down }, long_press: { page: flaps_up } }
    leds:
      b5: { press: { page: engine } }
  engine:
    keys:
      8: { press: { page: starter_up }, long_press: { page: starter_down } }
  flaps_down: {}
  flaps_up: {}
  starter_up: {}
  starter_down: {}
"#,
        );
        for long in [false, true] {
            app.load_page("pfi");
            app.handle_key(8, true);
            if long {
                app.key_down[8] = Some(Instant::now() - LONG_PRESS);
            }
            app.load_page("engine");
            app.handle_key(8, true); // duplicate touch while still down
            app.handle_key(8, false);
            assert_eq!(app.pending_page, None);

            // A fresh touch on ENGINE works normally.
            app.handle_key(8, true);
            app.handle_key(8, false);
            assert_eq!(app.pending_page.take().as_deref(), Some("starter_up"));
        }

        // Navigation and release can also arrive in one burst, before load_page.
        app.load_page("pfi");
        app.handle_key(8, true);
        app.handle_input(Event::Button {
            index: 5,
            pressed: true,
        });
        app.handle_key(8, false);
        assert_eq!(app.pending_page.as_deref(), Some("engine"));
    }

    /// A `hold` key tracks its command from touch to release (the starter
    /// case: begin on press, end on release).
    #[test]
    fn hold_key_tracks_command_until_release() {
        let yaml = r#"
home: main
pages:
  main:
    keys:
      0: { draw: { text: IGN }, hold: { command: sim/starters/engage_starter_1 } }
  other: {}
"#;
        let mut app = test_app(yaml);
        app.load_page("main");

        app.handle_input(Event::Key { index: 0, pressed: true });
        app.load_page("other");
        assert_eq!(app.key_hold[0].as_deref(), Some("sim/starters/engage_starter_1"));
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.key_hold[0], None);
    }

    /// Connected while X-Plane is still loading: the page's dataref doesn't
    /// resolve yet. Once it does, the retry picks it up and subscribes —
    /// no page switch needed.
    #[test]
    fn unresolved_refs_retry_until_loaded() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        // A fake X-Plane: REST and WebSocket on one port, told apart by peeking
        // for the upgrade header. Datarefs are "not found" until `loaded`.
        let loaded = Arc::new(AtomicBool::new(false));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        {
            let loaded = loaded.clone();
            thread::spawn(move || {
                let mut sockets = Vec::new(); // keep WS sessions open
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let mut buf = [0u8; 2048];
                    let n = stream.peek(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    if req.contains("Upgrade: websocket") {
                        if let Ok(ws) = tungstenite::accept(stream) {
                            sockets.push(ws);
                        }
                        continue;
                    }
                    let _ = stream.read(&mut buf);
                    let body = if req.starts_with("GET /api/capabilities") {
                        r#"{"api":{"versions":["v2"]}}"#
                    } else if req.contains("sim/spd") && loaded.load(Ordering::SeqCst) {
                        r#"{"data":[{"id":7,"is_writable":false}]}"#
                    } else {
                        r#"{"data":[]}"#
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
        }

        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { text: SPD, value: sim/spd } }\n";
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        let (sim, updates) = Sim::connect("127.0.0.1", port).unwrap();
        app.sim_up(sim, updates, "127.0.0.1".into());
        app.load_page("main");
        assert!(app.unresolved_at.is_some(), "still loading: unresolved");
        assert!(app.subscribed.is_empty());

        // Too soon: no retry yet, even once loaded.
        loaded.store(true, Ordering::SeqCst);
        app.retry_unresolved();
        assert!(app.subscribed.is_empty());

        // Retry interval elapsed: resolved and subscribed.
        app.unresolved_at = Some(Instant::now() - RESOLVE_RETRY);
        app.retry_unresolved();
        assert_eq!(app.subscribed, vec![7]);
        assert!(app.unresolved_at.is_none());
    }

    /// An unplugged deck never sends its releases: resetting input state
    /// makes the first touch after a replug a rising edge again.
    #[test]
    fn reset_inputs_unsticks_held_key() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { text: GO }, press: { page: go } }\n  go: {}\n";
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");

        app.handle_input(Event::Key { index: 0, pressed: true });
        app.pending_page = None;
        // Unplugged mid-touch: no release arrives. Replugged, touched again.
        app.reset_inputs();
        app.handle_input(Event::Key { index: 0, pressed: true });
        assert_eq!(app.pending_page.as_deref(), Some("go"));
    }

    /// Updates for datarefs the current page doesn't subscribe (in flight
    /// from a page just left) are dropped.
    #[test]
    fn updates_for_unsubscribed_refs_are_dropped() {
        let yaml = "home: main\npages:\n  main: {}\n";
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.subscribed = vec![1];
        app.apply(AppEvent::Data(Update { id: 1, value: DataValue::Num(1.0) }));
        app.apply(AppEvent::Data(Update { id: 2, value: DataValue::Num(2.0) }));
        assert!(app.values.contains_key(&1));
        assert!(!app.values.contains_key(&2));
    }

    /// The TUI mirror derives from the same tile the deck draws, so bar
    /// gauges show their readouts there too.
    #[test]
    fn bar_gauge_mirrors_readouts() {
        let yaml = concat!(
            "home: main\npages:\n  main:\n    keys:\n",
            "      0: { draw: { text: FUEL, max: 40, low: 10, format: \"{:.0}\", bars: [ { value: \"f/q[0]\", tag: L }, { value: \"f/q[1]\", tag: R } ] } }\n"
        );
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");
        app.dr_ids.insert("f/q".to_string(), 1);
        app.values.insert(1, DataValue::Array(vec![24.0, 3.0]));
        let view = app.key_view(0);
        assert_eq!((view.label.as_str(), view.value.as_str()), ("FUEL", "24 3"));
        let Tile::Bars { bars, .. } = app.tile(0) else { panic!("expected bars") };
        assert_eq!(bars[0].color, render::BAND_GREEN);
        assert_eq!(bars[1].color, render::BAND_RED); // under half of `low`
    }

    /// `dash_below` shows dashes under the floor, the real number at or above.
    #[test]
    fn dash_below_floors_to_dashes() {
        let yaml = concat!(
            "home: main\npages:\n  main:\n    keys:\n",
            "      0: { draw: { text: SPD, value: spd/kts, format: \"{:.0}\", dash_below: 20 } }\n"
        );
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");
        app.dr_ids.insert("spd/kts".to_string(), 1);

        app.values.insert(1, DataValue::Num(-3.0)); // parked jitter
        assert_eq!(app.key_view(0).value, "---");
        app.values.insert(1, DataValue::Num(12.0)); // taxi, still below floor
        assert_eq!(app.key_view(0).value, "---");
        app.values.insert(1, DataValue::Num(85.0)); // flying
        assert_eq!(app.key_view(0).value, "85");
    }

    #[test]
    fn formatting() {
        assert_eq!(format_value("{:.0}", 95.4), "95");
        assert_eq!(format_value("{:.1}", 95.46), "95.5");
        assert_eq!(format_value("{:.0} ft", 5500.0), "5500 ft");
        assert_eq!(format_value("{:.0}%", 80.2), "80%");
        assert_eq!(format_value("{}", 24.0), "24");
        assert_eq!(format_value("{}", 24.5), "24.5");
        assert_eq!(format_value("ON", 1.0), "ON");
        // Negative zero never shows: idle gauges must not flap between 0 and -0.
        assert_eq!(format_value("{:.0}", -0.4), "0");
        assert_eq!(format_value("{:.1}", -0.04), "0.0");
        assert_eq!(format_value("{}", -0.0), "0");
        assert_eq!(format_value("{:.0} rpm", -0.4), "0 rpm");
        // Real negative values keep their sign.
        assert_eq!(format_value("{:.0}", -5.4), "-5");
        assert_eq!(format_value("{:.1}", -0.06), "-0.1");
    }
}
