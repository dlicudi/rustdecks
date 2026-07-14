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
use crate::device::{Event, LoupedeckLive, Reader};
use crate::mirror::{Cell, DeckState, KeyKind, KeyView, LedView, SharedDeck};
use crate::render::{self, Renderer, Style};
use crate::sim::{self, DataValue, Sim, Update};

/// Most recent input events kept for the TUI mirror.
const EVENT_LOG: usize = 12;

/// A key held at least this long fires its `long_press` action on release.
const LONG_PRESS: Duration = Duration::from_millis(500);

enum AppEvent {
    Input(Event),
    Data(Update),
    /// A (re)connected sim session, delivered by the connector thread.
    SimUp(Sim, Receiver<Update>),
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
    let host = if profile.sim.host == "auto" {
        match sim::discover(Duration::from_secs(5)) {
            Some(a) => {
                if verbose { println!("sim: X-Plane {} at {}", a.xplane_version, a.host); }
                a.host
            }
            None => {
                if verbose { println!("sim: no beacon; trying 127.0.0.1"); }
                "127.0.0.1".to_string()
            }
        }
    } else {
        profile.sim.host.clone()
    };
    // The deck still renders (icons, labels, nav, LEDs) without the sim, so we
    // never block on it: a connector thread delivers each session as a SimUp
    // event, retrying with backoff whenever the connection is missing or lost.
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

    // --- Main loop: block, drain the burst, then redraw what changed ---
    while let Ok(ev) = rx.recv() {
        app.apply(ev);
        while let Ok(ev) = rx.try_recv() {
            app.apply(ev);
        }
        match app.pending_page.take() {
            Some(page) => app.load_page(&page),
            None => app.redraw_changed(),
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
fn spawn_sim_connector(host: String, port: u16, tx: mpsc::Sender<AppEvent>) {
    thread::spawn(move || {
        let mut delay = Duration::from_secs(1);
        loop {
            if let Ok((sim, updates)) = Sim::connect(&host, port) {
                let _ = tx.send(AppEvent::SimUp(sim, updates));
                return;
            }
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(10));
        }
    });
}

/// A surface that can show text, for change-tracking. Side strips track per row.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
enum Surface {
    Key(u8),
    Left,
    Right,
}

struct App {
    profile: Profile,
    device: Option<LoupedeckLive>,
    sim: Option<Sim>,
    renderer: Renderer,
    values: HashMap<i64, DataValue>,
    dr_ids: HashMap<String, i64>,
    cmd_ids: HashMap<String, i64>,
    current_page: String,
    pending_page: Option<String>,
    /// Current page's encoders/leds, profile defaults merged with page overrides.
    eff_encoders: HashMap<String, Encoder>,
    eff_leds: HashMap<String, Led>,
    key_pressed: [bool; 12],
    /// When a held key has a `long_press` bound: the press time, so the
    /// release can pick between the short and long action.
    key_down: [Option<Instant>; 12],
    /// The command a `hold` key began on touch, ended on release. Kept by
    /// name so the release finds it even if the page changed mid-hold.
    key_hold: [Option<String>; 12],
    enc_pressed: [bool; 6],
    btn_pressed: [bool; 8],
    /// Last rendered text content per surface, to suppress redundant redraws.
    last: HashMap<Surface, String>,
    /// TUI mirror (None when driving only the physical deck).
    mirror: Option<SharedDeck>,
    events: VecDeque<String>,
    device_status: String,
    sim_status: String,
    /// Loaded aircraft ("ICAO · description"), fetched once per sim session.
    aircraft: String,
    /// Resolved sim host, kept for reconnects and status lines.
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
            current_page: String::new(),
            pending_page: None,
            eff_encoders: HashMap::new(),
            eff_leds: HashMap::new(),
            key_pressed: [false; 12],
            key_down: [None; 12],
            key_hold: std::array::from_fn(|_| None),
            enc_pressed: [false; 6],
            btn_pressed: [false; 8],
            last: HashMap::new(),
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
                self.values.insert(u.id, u.value);
                self.updates += 1;
                self.total_updates += 1;
            }
            AppEvent::SimUp(sim, updates) => self.sim_up(sim, updates),
            AppEvent::SimDown => self.sim_down(),
            AppEvent::DeviceUp(device, port) => self.device_up(device, port),
            AppEvent::DeviceDown => self.device_down(),
        }
    }

    /// Adopt a fresh sim session, then re-run the current page so dataref and
    /// command ids are re-resolved and subscriptions re-established (an X-Plane
    /// restart invalidates every previously resolved id).
    fn sim_up(&mut self, sim: Sim, updates: Receiver<Update>) {
        watch_sim(updates, self.tx.clone());
        self.sim = Some(sim);
        self.dr_ids.clear();
        self.cmd_ids.clear();
        self.values.clear();
        self.sim_status = format!("connected {}", self.sim_host);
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
            println!("sim: Web API connected");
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
        self.device_status = "reconnecting".to_string();
        spawn_device_connector(self.tx.clone());
        if self.mirror.is_none() {
            eprintln!("device: connection lost; reconnecting");
        }
        self.log_line("device lost".to_string());
    }

    /// The sim WebSocket died: blank the stale values and start reconnecting.
    fn sim_down(&mut self) {
        self.sim = None;
        self.values.clear();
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
                if let Some(a) = self.encoder_turn_action(index, clockwise) {
                    self.execute(a);
                }
            }
            Event::EncoderPress { index, pressed } => {
                if self.edge(index as usize, pressed, Input::Enc) {
                    if let Some(a) = self.encoder_press_action(index) {
                        self.execute(a);
                    }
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
            } else if self.long_press_action(index).is_some() {
                self.key_down[i] = Some(Instant::now());
            } else if let Some(a) = self.key_action(index) {
                self.execute(a);
            }
        } else if !pressed && was {
            if let Some(command) = self.key_hold[i].take() {
                if let Some(id) = self.command_id(&command) {
                    if let Some(s) = self.sim.as_ref() {
                        s.end_command(id);
                    }
                }
            } else if let Some(at) = self.key_down[i].take() {
                let action = if at.elapsed() >= LONG_PRESS {
                    self.long_press_action(index)
                } else {
                    self.key_action(index)
                };
                if let Some(a) = action {
                    self.execute(a);
                }
            }
        }
    }

    // --- Action lookup on the current page (cloned out to free the borrow) ---

    fn key_action(&self, index: u8) -> Option<Action> {
        self.page().keys.get(&index)?.press.clone()
    }
    fn long_press_action(&self, index: u8) -> Option<Action> {
        self.page().keys.get(&index)?.long_press.clone()
    }
    fn hold_action(&self, index: u8) -> Option<Action> {
        self.page().keys.get(&index)?.hold.clone()
    }
    fn encoder_turn_action(&self, index: u8, cw: bool) -> Option<Action> {
        let e = self.eff_encoders.get(&format!("e{index}"))?;
        if cw { e.turn_cw.clone() } else { e.turn_ccw.clone() }
    }
    fn encoder_press_action(&self, index: u8) -> Option<Action> {
        self.eff_encoders.get(&format!("e{index}"))?.press.clone()
    }
    fn led_action(&self, index: u8) -> Option<Action> {
        self.eff_leds.get(&format!("b{index}"))?.press.clone()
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
                let (name, _) = sim::split_ref(&dataref);
                if let Some(id) = self.dataref_id(name) {
                    if let Some(s) = self.sim.as_ref() {
                        s.set_dataref(id, value);
                    }
                }
            }
            Action::Page { page } => self.pending_page = Some(page),
        }
    }

    // --- Page loading: resolve ids, subscribe, set LEDs, full redraw ---

    fn load_page(&mut self, name: &str) {
        if !self.profile.pages.contains_key(name) {
            eprintln!("page `{name}` not found; ignoring");
            return;
        }
        self.current_page = name.to_string();
        self.last.clear();

        // Merge inherited defaults with this page's encoders/leds (page wins per id).
        let page = &self.profile.pages[name];
        self.eff_encoders = merge(&self.profile.encoders, &page.encoders);
        self.eff_leds = merge(&self.profile.leds, &page.leds);

        // Resolve and subscribe every dataref the page displays.
        let refs = self.page_value_refs();
        let mut ids = Vec::new();
        for r in refs {
            let (n, _) = sim::split_ref(&r);
            if let Some(id) = self.dataref_id(n) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
        if let Some(s) = self.sim.as_ref() {
            s.subscribe(&ids);
        }

        // Static LED colors.
        for b in 0..8u8 {
            if let Some(led) = self.eff_leds.get(&format!("b{b}")) {
                if let Some(rgb) = led.color.as_deref().and_then(render::parse_color) {
                    self.dev_set_color(b, rgb);
                }
            }
        }

        // Full redraw.
        for k in 0..12u8 {
            self.render_key(k);
        }
        self.render_strip(Surface::Left);
        self.render_strip(Surface::Right);
    }

    /// Recompute and redraw only the surfaces whose text changed.
    fn redraw_changed(&mut self) {
        for k in 0..12u8 {
            self.render_key(k);
        }
        self.render_strip(Surface::Left);
        self.render_strip(Surface::Right);
    }

    fn render_key(&mut self, index: u8) {
        let draw = self.page().keys.get(&index).and_then(|k| k.draw.as_ref());
        // No draw on this page: blank the key so leftovers from a prior page
        // (e.g. the index menu's icons) don't linger after a page switch.
        let Some(draw) = draw else {
            let content = String::new();
            if self.last.get(&Surface::Key(index)) == Some(&content) {
                return;
            }
            let buf = self.renderer.key(None, None, &Style::default());
            if self.dev_draw_key(index, &buf) {
                self.last.insert(Surface::Key(index), content);
            }
            return;
        };

        // Icon: an icon glyph (optionally with a label) — for nav/menu keys.
        if let Some(glyph) = draw.icon.as_deref().and_then(render::icon_glyph) {
            let label = draw.text.clone();
            let content = format!("I\u{0}{glyph}\u{0}{}", label.as_deref().unwrap_or(""));
            if self.last.get(&Surface::Key(index)) == Some(&content) {
                return;
            }
            let style = style_for(draw);
            let buf = self.renderer.icon_key(glyph, label.as_deref(), &style);
            if self.dev_draw_key(index, &buf) {
                self.last.insert(Surface::Key(index), content);
            }
            return;
        }

        // Annunciator: lit_color present -> on/off rendering driven by the value.
        if let Some(lit_color) = draw.lit_color.as_deref().and_then(render::parse_color) {
            let lit = self.value_number(draw).map(|v| v >= 0.5).unwrap_or(false);
            let label = draw.text.clone().unwrap_or_default();
            let content = format!("A\u{0}{lit}\u{0}{label}");
            if self.last.get(&Surface::Key(index)) == Some(&content) {
                return;
            }
            let buf = self.renderer.annunciator(&label, lit, lit_color, &Style::default());
            if self.dev_draw_key(index, &buf) {
                self.last.insert(Surface::Key(index), content);
            }
            return;
        }

        // Bar gauge: one or two vertical tanks (e.g. fuel L/R) with readouts,
        // banded green/amber/red against `low`; gray dashes while no data.
        if let Some(specs) = &draw.bars {
            let max = draw.max.unwrap_or(1.0);
            let bars: Vec<render::Bar> = specs
                .iter()
                .map(|spec| {
                    let tag = spec.tag.as_ref().and_then(|t| t.chars().next());
                    match self.ref_number(&spec.value, draw) {
                        Some(v) => {
                            let low = draw.low.unwrap_or(f64::NEG_INFINITY);
                            let color = if v < low / 2.0 {
                                render::BAND_RED
                            } else if v < low {
                                render::BAND_AMBER
                            } else {
                                render::BAND_GREEN
                            };
                            let text = format_value(draw.format.as_deref().unwrap_or("{}"), v);
                            render::Bar { tag, frac: (v / max) as f32, text, color }
                        }
                        None => render::Bar {
                            tag,
                            frac: 0.0,
                            text: "---".to_string(),
                            color: render::BAND_GRAY,
                        },
                    }
                })
                .collect();
            let label = draw.text.clone();
            // Quantize frac so sub-pixel value jitter doesn't force redraws.
            let content: String = bars
                .iter()
                .map(|b| format!("G\u{0}{:?}{}{:?}{:?}", b.tag, (b.frac * 64.0).round(), b.text, b.color))
                .chain(label.clone())
                .collect();
            if self.last.get(&Surface::Key(index)) == Some(&content) {
                return;
            }
            let buf = self.renderer.bar_key(label.as_deref(), &bars, &style_for(draw));
            if self.dev_draw_key(index, &buf) {
                self.last.insert(Surface::Key(index), content);
            }
            return;
        }

        let label = draw.text.clone();
        // A value-bound key with no data yet shows dashes on the segment face;
        // only keys with no binding at all render as label buttons.
        let value = self
            .value_text(draw)
            .or_else(|| draw.value.as_ref().map(|_| "---".to_string()));
        let mut style = style_for(draw);
        // Label-only keys render as a raised button when something happens on
        // press; an inert one (a page cluster's current tab) renders latched in.
        style.pressable = self
            .page()
            .keys
            .get(&index)
            .is_some_and(|k| k.press.is_some() || k.long_press.is_some() || k.hold.is_some());
        // Only buttons render press state, so value tiles don't redraw on taps.
        style.pressed = value.is_none() && self.key_pressed[index as usize];
        let content = format!(
            "{}\u{0}{}\u{0}{}",
            label.as_deref().unwrap_or(""),
            value.as_deref().unwrap_or(""),
            style.pressed
        );
        if self.last.get(&Surface::Key(index)) == Some(&content) {
            return;
        }
        let buf = self.renderer.key(label.as_deref(), value.as_deref(), &style);
        if self.dev_draw_key(index, &buf) {
            self.last.insert(Surface::Key(index), content);
        }
    }

    fn render_strip(&mut self, side: Surface) {
        let base = if side == Surface::Left { 0 } else { 3 };
        let cells: [Option<(String, String)>; 3] =
            [self.enc_cell(base), self.enc_cell(base + 1), self.enc_cell(base + 2)];
        let content = format!("{cells:?}");
        if self.last.get(&side) == Some(&content) {
            return;
        }
        let buf = self.renderer.side_strip(&cells, &Style::default());
        if self.dev_draw_strip(side == Surface::Left, &buf) {
            self.last.insert(side, content);
        }
    }

    // Device draws are no-ops (returning success) when running without hardware.
    // Both count toward the redraw meter: they're only reached after the `last`
    // change-tracking cache misses, so they equal the work actually pushed.
    fn dev_draw_key(&mut self, index: u8, buf: &[u8]) -> bool {
        self.redraws += 1;
        self.total_redraws += 1;
        self.device.as_mut().map_or(true, |d| d.draw_key(index, buf).is_ok())
    }
    fn dev_draw_strip(&mut self, left: bool, buf: &[u8]) -> bool {
        self.redraws += 1;
        self.total_redraws += 1;
        self.device.as_mut().map_or(true, |d| {
            if left { d.draw_left(buf) } else { d.draw_right(buf) }.is_ok()
        })
    }
    fn dev_set_color(&mut self, index: u8, rgb: [u8; 3]) {
        if let Some(d) = self.device.as_mut() {
            let _ = d.set_button_color(index, rgb);
        }
    }

    fn enc_cell(&self, index: u8) -> Option<(String, String)> {
        let draw = self.eff_encoders.get(&format!("e{index}"))?.draw.as_ref()?;
        let label = draw.text.clone().unwrap_or_default();
        // Same rule as keys: bound but no data yet -> dashes, unbound -> blank.
        let value = self
            .value_text(draw)
            .or_else(|| draw.value.as_ref().map(|_| "---".to_string()))
            .unwrap_or_default();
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
        let encs = self.eff_encoders.values().filter_map(|e| e.draw.as_ref());
        keys.chain(encs)
            .flat_map(|d| {
                let bars = d.bars.iter().flatten().map(|b| b.value.clone());
                d.value.clone().into_iter().chain(bars)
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
            Event::Key { index, pressed } => format!("key {index} {}", down(pressed)),
            Event::EncoderTurn { index, clockwise } => {
                format!("e{index} turn {}", if clockwise { "cw" } else { "ccw" })
            }
            Event::EncoderPress { index, pressed } => format!("e{index} push {}", down(pressed)),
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

    fn key_view(&self, index: u8) -> KeyView {
        let Some(draw) = self.page().keys.get(&index).and_then(|k| k.draw.as_ref()) else {
            return KeyView::default();
        };
        let label = draw.text.clone().unwrap_or_default();
        let accent = draw.accent.as_deref().and_then(render::parse_color);
        if draw.icon.is_some() {
            return KeyView { kind: KeyKind::Icon, label, accent, ..Default::default() };
        }
        if let Some(rgb) = draw.lit_color.as_deref().and_then(render::parse_color) {
            let lit = self.value_number(draw).map(|v| v >= 0.5).unwrap_or(false);
            return KeyView {
                kind: KeyKind::Annunciator { lit },
                label,
                lit_rgb: rgb,
                accent,
                ..Default::default()
            };
        }
        KeyView {
            kind: KeyKind::Text,
            label,
            value: self.value_text(draw).unwrap_or_default(),
            accent,
            ..Default::default()
        }
    }

    fn led_view(&self, index: u8) -> LedView {
        let Some(led) = self.eff_leds.get(&format!("b{index}")) else {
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

/// Merge inherited defaults with page overrides (page wins per id).
fn merge<T: Clone>(
    defaults: &std::collections::BTreeMap<String, T>,
    page: &std::collections::BTreeMap<String, T>,
) -> HashMap<String, T> {
    let mut m: HashMap<String, T> = defaults.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    for (k, v) in page {
        m.insert(k.clone(), v.clone());
    }
    m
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
        let AppEvent::SimUp(_sim, updates) = recv(&rx) else { panic!("expected SimUp") };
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
