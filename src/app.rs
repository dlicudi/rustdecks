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
use crate::render::{self, Renderer, Style};
use crate::sim::{self, DataValue, Sim, Update};

/// Most recent input events kept for the TUI mirror.
const EVENT_LOG: usize = 12;

/// A key held at least this long fires its `long_press` action on release.
const LONG_PRESS: Duration = Duration::from_millis(500);
/// Marker appended to an encoder's side-cell label while it's in coarse mode.
const COARSE_MARK: &str = " \u{bb}";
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

    // --- Main loop: block (with an idle tick for selection timeouts), drain
    // the burst, then redraw what changed ---
    loop {
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(ev) => app.apply(ev),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                app.clear_stale_selection();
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
    Annunciator { label: String, lit: bool, color: [u8; 3] },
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
    /// selection). Set by tapping a `tune` key's tile half or the side cell;
    /// stamped for the inactivity timeout; reset on every page load.
    enc_sel: [Option<(bool, Instant)>; 6],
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
            // A touch on the side cell: for a stepped encoder (coarse
            // bindings present) it toggles fine/coarse — the cell shows `»`
            // while coarse; otherwise it's just a bigger press target.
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

    /// Clear tuning-field selections older than `SELECT_TIMEOUT` (called on
    /// the main loop's idle tick); the highlight fades back to none.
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
        self.current_page = name.to_string();
        // Fresh page, fresh fields: never inherit a stale selection.
        self.enc_sel = [None; 6];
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
            return Tile::Annunciator { label: draw.text.clone().unwrap_or_default(), lit, color };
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

        // A value-bound key with no data yet shows dashes on the segment face;
        // only keys with no binding at all render as label buttons.
        let value = self
            .value_text(draw)
            .or_else(|| draw.value.as_ref().map(|_| "---".to_string()));
        // Label-only keys render as a raised button when something happens on
        // press; an inert one (a page cluster's current tab) renders latched in.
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
        let r = &self.renderer;
        let buf = match &tile {
            Tile::Blank => r.key(None, None, &Style::default()),
            Tile::Icon { glyph, label, style } => r.icon_key(*glyph, label.as_deref(), style),
            Tile::Annunciator { label, lit, color } => {
                r.annunciator(label, *lit, *color, &Style::default())
            }
            Tile::Bars { label, bars, style } => r.bar_key(label.as_deref(), bars, style),
            Tile::Radio { stby, act, style } => r.radio_key(stby.as_deref(), act.as_deref(), style),
            Tile::Text { label, value, style } => r.key(label.as_deref(), value.as_deref(), style),
        };
        if self.dev_write(|d| d.draw_key(index, &buf)) {
            self.last_keys[slot] = Some(tile);
        }
    }

    /// Redraw side strip 0 (left, e0..e2) or 1 (right, e3..e5) if its cells changed.
    fn render_strip(&mut self, side: usize) {
        let base = side as u8 * 3;
        let cells: Strip = [self.enc_cell(base), self.enc_cell(base + 1), self.enc_cell(base + 2)];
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
        // A stepped encoder shows its tuning step where the knob lives: a dim
        // dot for fine, a bigger amber circle for coarse. When a value is
        // bound there's no room, so the label carries the » mark instead.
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
        let (name, index) = sim::split_ref(vref);
        let id = *self.dr_ids.get(name)?;
        let raw = self.values.get(&id)?.scalar(index)?;
        Some(raw * draw.scale.unwrap_or(1.0) + draw.offset.unwrap_or(0.0))
    }

    /// The formatted display string for a draw's `value`, if data exists.
    /// Below `dash_below` the readout is dashes, not a number (a PFD floor).
    fn value_text(&self, draw: &Draw) -> Option<String> {
        let v = self.value_number(draw)?;
        if draw.dash_below.is_some_and(|floor| v < floor) {
            return Some("---".to_string());
        }
        Some(format_value(draw.format.as_deref().unwrap_or("{}"), v))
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
            Tile::Annunciator { label, lit, color } => KeyView {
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
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");
        let cw = Event::EncoderTurn { index: 0, clockwise: true };
        let tap = |app: &mut App| {
            app.handle_input(Event::Key { index: 0, pressed: true });
            app.handle_input(Event::Key { index: 0, pressed: false });
        };

        // Untouched: fine turns; a tile tap is the swap.
        app.handle_input(cw);
        assert_eq!(app.pending_page.as_deref(), Some("fine"));
        tap(&mut app);
        assert_eq!(app.pending_page.as_deref(), Some("swapped"));

        // Knob push toggles to coarse; a second push back to fine.
        app.handle_input(Event::EncoderPress { index: 0, pressed: true });
        app.handle_input(Event::EncoderPress { index: 0, pressed: false });
        app.handle_input(cw);
        assert_eq!(app.pending_page.as_deref(), Some("coarse"));
        app.handle_input(Event::EncoderPress { index: 0, pressed: true });
        app.handle_input(Event::EncoderPress { index: 0, pressed: false });
        app.handle_input(cw);
        assert_eq!(app.pending_page.as_deref(), Some("fine"));

        // A held tap past the threshold fires long_press, not the swap.
        app.handle_input(Event::Key { index: 0, pressed: true });
        thread::sleep(LONG_PRESS + Duration::from_millis(20));
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.pending_page.as_deref(), Some("guard"));

        // Stale coarse falls back to fine on the idle tick.
        app.enc_sel[0] = Some((true, Instant::now() - SELECT_TIMEOUT));
        app.clear_stale_selection();
        assert!(app.enc_sel[0].is_none());
        app.handle_input(cw);
        assert_eq!(app.pending_page.as_deref(), Some("fine"));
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
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");

        // Armed on touch, nothing fires yet; a quick release fires `press`.
        app.handle_input(Event::Key { index: 0, pressed: true });
        assert_eq!(app.pending_page, None);
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.pending_page.as_deref(), Some("short"));

        // A hold past the threshold fires `long_press` on release.
        app.pending_page = None;
        app.handle_input(Event::Key { index: 0, pressed: true });
        thread::sleep(LONG_PRESS);
        app.handle_input(Event::Key { index: 0, pressed: false });
        assert_eq!(app.pending_page.as_deref(), Some("long"));

        // No long_press bound -> fires immediately on touch, as before.
        app.pending_page = None;
        app.handle_input(Event::Key { index: 1, pressed: true });
        assert_eq!(app.pending_page.as_deref(), Some("short"));
        app.handle_input(Event::Key { index: 1, pressed: false });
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
"#;
        let profile = Profile::parse(yaml).unwrap();
        let (tx, _rx) = mpsc::channel();
        let renderer = Renderer::new().unwrap();
        let mut app =
            App::new(profile, renderer, None, "test".into(), None, "test".into(), tx);
        app.load_page("main");

        app.handle_input(Event::Key { index: 0, pressed: true });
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
