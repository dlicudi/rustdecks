//! Profile schema: a single YAML file describing one deck's pages, what each
//! input does (`Action`) and what each surface shows (`Draw`).
//!
//! Hardware vocabulary (Loupedeck Live):
//!   - keys      `0..=11`  the 4x3 touch grid (90x90 each)
//!   - encoders  `e0..=e5` six rotary knobs; `e0..e2` draw to the left
//!     side strip, `e3..e5` to the right (each cell 60x90)
//!   - leds      `b0..=b7` eight round RGB buttons below the screen

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::render;

/// Top-level profile, one per YAML file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    #[serde(default)]
    pub device: Device,
    /// Screen/LED brightness, 0.0..=1.0.
    #[serde(default = "default_brightness")]
    pub brightness: f32,
    #[serde(default)]
    pub sim: Sim,
    /// ICAO type this profile is built for; no-args startup matches it
    /// against the sim's loaded aircraft to pick a profile automatically.
    #[serde(default)]
    pub aircraft: Option<String>,
    /// Encoders inherited by every page (a page may override per-id).
    #[serde(default)]
    pub encoders: BTreeMap<String, Encoder>,
    /// LEDs inherited by every page (a page may override per-id).
    #[serde(default)]
    pub leds: BTreeMap<String, Led>,
    /// Name of the page shown at startup.
    pub home: String,
    pub pages: BTreeMap<String, Page>,
}

#[derive(Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Device {
    #[default]
    LoupedeckLive,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sim {
    /// `"auto"` to discover via the X-Plane UDP beacon, or a host/IP.
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    #[serde(default)]
    pub keys: BTreeMap<u8, Key>,
    #[serde(default)]
    pub encoders: BTreeMap<String, Encoder>,
    #[serde(default)]
    pub leds: BTreeMap<String, Led>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Key {
    pub draw: Option<Draw>,
    pub press: Option<Action>,
    pub long_press: Option<Action>,
    /// A command held active for as long as the key is held (begin on touch,
    /// end on release) — a starter key. Exclusive with press/long_press.
    pub hold: Option<Action>,
    /// This key is the tuning face for encoder `eN`: its value highlights the
    /// digit group the encoder currently drives (amber — the fraction group
    /// when fine, the integer group when coarse; the knob push or its side
    /// cell toggles the step). Taps on the tile fire `press` as usual — on a
    /// radio tile, the swap.
    pub tune: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Encoder {
    /// Rendered into this encoder's side-strip cell.
    pub draw: Option<Draw>,
    /// Turn a bounded selector or rheostat using the draw's raw dataref.
    pub adjust: Option<Adjustment>,
    pub turn_cw: Option<Action>,
    pub turn_ccw: Option<Action>,
    /// Fired instead of `turn_cw`/`turn_ccw` while the encoder is in coarse
    /// mode. A knob push or side-strip touch toggles fine/coarse when
    /// configured. Otherwise both inputs fire `press`.
    pub turn_cw_coarse: Option<Action>,
    pub turn_ccw_coarse: Option<Action>,
    pub press: Option<Action>,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Adjustment {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Led {
    /// `#rrggbb` or a named color; may be driven by a dataref later.
    pub color: Option<String>,
    pub press: Option<Action>,
}

/// What a surface shows. A static `text` label and/or a live `value` (a
/// dataref) transformed by `scale`/`offset` and rendered with `format`.
///
/// If `lit_color` is set, the surface renders as an annunciator: the value is
/// treated as on/off state (>= 0.5 is on). A light bar appears above
/// the label. The lens stays neutral while off.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draw {
    pub text: Option<String>,
    /// Dataref path whose value is displayed.
    pub value: Option<String>,
    /// Standby-frequency dataref: presence switches the key to a radio tile —
    /// standby on top (amber, carries the tuning-field highlight), the active
    /// frequency (`value`) below in green, no label. The shared
    /// `scale`/`offset`/`format` apply to both lines.
    pub standby: Option<String>,
    /// Numeric format, e.g. `"{:.0}"`. The speed dial and unindexed ToLiss
    /// thrust levers have mode-aware defaults. Other readings default to `"{}"`.
    pub format: Option<String>,
    /// Selector labels indexed by the scaled value, starting at zero.
    pub positions: Option<Vec<String>>,
    pub scale: Option<f64>,
    pub offset: Option<f64>,
    /// Below this value (after scale/offset) the readout shows dashes instead
    /// of a number, like a glass PFD that stops indicating below a floor —
    /// e.g. airspeed under 20 kt, which otherwise jitters around zero at rest.
    pub dash_below: Option<f64>,
    pub text_color: Option<String>,
    pub bg_color: Option<String>,
    /// Annunciator on-color; presence switches the surface to on/off rendering.
    pub lit_color: Option<String>,
    /// Icon glyph name (e.g. `engine`) or hex codepoint; renders as an icon key.
    pub icon: Option<String>,
    /// Accent bar color painted along the bottom edge of the key.
    pub accent: Option<String>,
    /// Vertical tank bars (one or two); presence switches the key to bar-gauge
    /// rendering (like the Perspective Fuel Qty box). The shared
    /// `scale`/`offset`/`format` apply to every bar's value and readout.
    pub bars: Option<Vec<BarSpec>>,
    /// Bar full scale (after scale/offset). Required with `bars`.
    pub max: Option<f64>,
    /// Below this a bar and its readout turn amber; below half of it, red.
    pub low: Option<f64>,
}

/// One tank of a bar-gauge key (`bars`), e.g. fuel L or R.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BarSpec {
    /// Dataref path for this bar's quantity.
    pub value: String,
    /// Single letter shown above the bar (e.g. `L`).
    pub tag: Option<String>,
}

/// What an input does. Untagged: the present field selects the variant, so the
/// YAML reads naturally (`press: { command: ... }`, `press: { page: ... }`).
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Action {
    Command {
        command: String,
    },
    Page {
        page: String,
    },
    SetDataref {
        #[serde(rename = "set-dataref")]
        dataref: String,
        value: f64,
    },
    /// A two-command switch (`press: { on: ..., off: ... }`) for aircraft that
    /// ship separate ON/OFF commands but no toggle: fires `off` while the
    /// key's own lamp reads lit (its `value` >= 0.5 after scale/offset — the
    /// annunciator test), `on` otherwise. Keys only; needs `draw.value`.
    Toggle {
        on: String,
        off: String,
    },
}

fn default_brightness() -> f32 {
    0.7
}
fn default_host() -> String {
    "auto".to_string()
}
fn default_port() -> u16 {
    8086
}

impl Default for Sim {
    fn default() -> Self {
        Sim {
            host: default_host(),
            port: default_port(),
        }
    }
}

impl Profile {
    /// Parse and validate a profile from YAML text.
    pub fn parse(yaml: &str) -> Result<Profile, String> {
        let profile: Profile =
            serde_yaml_ng::from_str(yaml).map_err(|e| format!("invalid YAML: {e}"))?;
        profile.validate()?;
        Ok(profile)
    }

    /// Check hardware bounds and cross-references that serde can't express.
    fn validate(&self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.brightness) {
            return Err(format!(
                "brightness must be 0.0..=1.0, got {}",
                self.brightness
            ));
        }
        if !self.pages.contains_key(&self.home) {
            return Err(format!("home page `{}` is not defined", self.home));
        }

        // Profile-level (inherited) defaults.
        check_ids("<defaults>", "encoder", self.encoders.keys(), 'e', 5)?;
        check_ids("<defaults>", "led", self.leds.keys(), 'b', 7)?;
        for action in default_actions(&self.encoders, &self.leds) {
            self.check_target("<defaults>", action)?;
        }
        check_no_toggle("<defaults>", default_actions(&self.encoders, &self.leds))?;
        check_visuals("<defaults>", &self.encoders, &self.leds, &BTreeMap::new())?;

        for (name, page) in &self.pages {
            for (&idx, key) in &page.keys {
                if idx > 11 {
                    return Err(format!("page `{name}`: key {idx} out of range (0..=11)"));
                }
                // `hold` keeps a command active while the key is held, so it
                // can't share the key with tap actions and must be a command.
                if key.hold.is_some() && (key.press.is_some() || key.long_press.is_some()) {
                    return Err(format!(
                        "page `{name}`: key {idx}: `hold` cannot be combined with `press`/`long_press`"
                    ));
                }
                if let Some(a) = &key.hold {
                    if !matches!(a, Action::Command { .. }) {
                        return Err(format!(
                            "page `{name}`: key {idx}: `hold` must be a command"
                        ));
                    }
                }
                // A toggle decides from the key's own reading.
                let toggles = [&key.press, &key.long_press]
                    .into_iter()
                    .any(|a| matches!(a, Some(Action::Toggle { .. })));
                if toggles && !key.draw.as_ref().is_some_and(|d| d.value.is_some()) {
                    return Err(format!(
                        "page `{name}`: key {idx}: `on`/`off` toggle needs a `draw.value` to read its state"
                    ));
                }
                if let Some(t) = &key.tune {
                    check_ids(name, "tune target", std::iter::once(t), 'e', 5)?;
                    if key.hold.is_some() {
                        return Err(format!(
                            "page `{name}`: key {idx}: `tune` cannot be combined with `hold`"
                        ));
                    }
                }
            }
            check_ids(name, "encoder", page.encoders.keys(), 'e', 5)?;
            check_ids(name, "led", page.leds.keys(), 'b', 7)?;
            check_no_toggle(name, default_actions(&page.encoders, &page.leds))?;
            for action in page.actions() {
                self.check_target(name, action)?;
            }
            check_visuals(&format!("page `{name}`"), &page.encoders, &page.leds, &page.keys)?;
        }
        Ok(())
    }

    /// A `page` action must target a defined page.
    fn check_target(&self, ctx: &str, action: &Action) -> Result<(), String> {
        if let Action::Page { page: target } = action {
            if !self.pages.contains_key(target) {
                return Err(format!("{ctx}: action targets undefined page `{target}`"));
            }
        }
        Ok(())
    }
}

/// Actions defined on inherited encoder/led defaults.
fn default_actions<'a>(
    encoders: &'a BTreeMap<String, Encoder>,
    leds: &'a BTreeMap<String, Led>,
) -> impl Iterator<Item = &'a Action> {
    let encs = encoders.values().flat_map(|e| {
        [
            e.press.as_ref(),
            e.turn_cw.as_ref(),
            e.turn_ccw.as_ref(),
            e.turn_cw_coarse.as_ref(),
            e.turn_ccw_coarse.as_ref(),
        ]
    });
    let leds = leds.values().map(|l| l.press.as_ref());
    encs.chain(leds).flatten()
}

/// Encoders and LEDs have no lamp of their own to read, so no toggles.
fn check_no_toggle<'a>(
    ctx: &str,
    mut actions: impl Iterator<Item = &'a Action>,
) -> Result<(), String> {
    if actions.any(|a| matches!(a, Action::Toggle { .. })) {
        return Err(format!("{ctx}: `on`/`off` toggles are for keys only"));
    }
    Ok(())
}

/// Validate every color and icon reference in a page's draws (or the profile
/// defaults) with the renderer's own parsers, so a typo fails `check` instead
/// of silently degrading at runtime.
fn check_visuals(
    ctx: &str,
    encoders: &BTreeMap<String, Encoder>,
    leds: &BTreeMap<String, Led>,
    keys: &BTreeMap<u8, Key>,
) -> Result<(), String> {
    for (idx, key) in keys {
        if let Some(d) = &key.draw {
            check_draw(&format!("{ctx} key {idx}"), d)?;
        }
    }
    for (id, e) in encoders {
        if let Some(d) = &e.draw {
            check_draw(&format!("{ctx} encoder {id}"), d)?;
        }
        if let Some(a) = e.adjust {
            if e.draw.as_ref().and_then(|d| d.value.as_ref()).is_none() {
                return Err(format!("{ctx} encoder {id}: `adjust` requires draw.value"));
            }
            if e.turn_cw.is_some() || e.turn_ccw.is_some()
                || e.turn_cw_coarse.is_some() || e.turn_ccw_coarse.is_some()
            {
                return Err(format!("{ctx} encoder {id}: `adjust` replaces turn actions"));
            }
            if !(a.min.is_finite() && a.max.is_finite() && a.min < a.max
                && a.step.is_finite() && a.step > 0.0 && a.step <= a.max - a.min)
            {
                return Err(format!("{ctx} encoder {id}: invalid `adjust` limits or step"));
            }
        }
    }
    for (id, l) in leds {
        if let Some(c) = &l.color {
            if render::parse_color(c).is_none() {
                return Err(format!("{ctx} led {id}: invalid color `{c}`"));
            }
        }
    }
    Ok(())
}

fn check_draw(ctx: &str, d: &Draw) -> Result<(), String> {
    if let Some(labels) = &d.positions {
        if d.value.is_none() || labels.len() < 2 || labels.iter().any(|s| s.trim().is_empty()) {
            return Err(format!("{ctx}: `positions` requires a `value` and at least two non-empty labels"));
        }
        if d.format.is_some() || d.standby.is_some() || d.lit_color.is_some()
            || d.icon.is_some() || d.bars.is_some()
        {
            return Err(format!(
                "{ctx}: `positions` cannot be combined with `format`/`standby`/`lit_color`/`icon`/`bars`"
            ));
        }
    }
    let colors = [
        ("text_color", &d.text_color),
        ("bg_color", &d.bg_color),
        ("lit_color", &d.lit_color),
        ("accent", &d.accent),
    ];
    for (field, color) in colors {
        if let Some(c) = color {
            if render::parse_color(c).is_none() {
                return Err(format!("{ctx}: invalid {field} `{c}`"));
            }
        }
    }
    if let Some(icon) = &d.icon {
        if render::icon_glyph(icon).is_none() {
            return Err(format!("{ctx}: unknown icon `{icon}`"));
        }
    }
    if let Some(bars) = &d.bars {
        if !(1..=2).contains(&bars.len()) {
            return Err(format!("{ctx}: `bars` must have 1 or 2 entries"));
        }
        if !d.max.is_some_and(|m| m > 0.0) {
            return Err(format!("{ctx}: `bars` requires a positive `max`"));
        }
        // Fields that would be silently ignored are errors instead.
        if d.value.is_some() || d.icon.is_some() || d.lit_color.is_some() || d.dash_below.is_some() {
            return Err(format!(
                "{ctx}: `bars` cannot be combined with `value`/`icon`/`lit_color`/`dash_below`"
            ));
        }
        for bar in bars {
            if bar.tag.as_ref().is_some_and(|t| t.chars().count() != 1) {
                return Err(format!("{ctx}: bar `tag` must be a single character"));
            }
        }
    } else if d.max.is_some() || d.low.is_some() {
        return Err(format!("{ctx}: `max`/`low` require `bars`"));
    }
    if d.standby.is_some() {
        if d.value.is_none() {
            return Err(format!("{ctx}: `standby` requires `value` (the active frequency)"));
        }
        if d.icon.is_some() || d.lit_color.is_some() || d.bars.is_some() || d.text.is_some() {
            return Err(format!(
                "{ctx}: `standby` cannot be combined with `text`/`icon`/`lit_color`/`bars`"
            ));
        }
    }
    Ok(())
}

/// Validate `eN` / `bN`-style ids against their max index.
fn check_ids<'a>(
    page: &str,
    kind: &str,
    ids: impl Iterator<Item = &'a String>,
    prefix: char,
    max: u8,
) -> Result<(), String> {
    for id in ids {
        let n = id
            .strip_prefix(prefix)
            .and_then(|n| n.parse::<u8>().ok())
            .filter(|&n| n <= max);
        if n.is_none() {
            return Err(format!(
                "page `{page}`: invalid {kind} id `{id}` (expected {prefix}0..={prefix}{max})"
            ));
        }
    }
    Ok(())
}

impl Page {
    /// All actions defined on this page, for cross-reference checks.
    fn actions(&self) -> impl Iterator<Item = &Action> {
        let keys = self
            .keys
            .values()
            .flat_map(|k| [k.press.as_ref(), k.long_press.as_ref()]);
        let encoders = self.encoders.values().flat_map(|e| {
            [
                e.press.as_ref(),
                e.turn_cw.as_ref(),
                e.turn_ccw.as_ref(),
                e.turn_cw_coarse.as_ref(),
                e.turn_ccw_coarse.as_ref(),
            ]
        });
        let leds = self.leds.values().map(|l| l.press.as_ref());
        keys.chain(encoders).chain(leds).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"
home: main
pages:
  main:
    keys:
      0:
        draw: { text: "GEN", value: "sim/cockpit2/electrical/generator_on[0]", format: "{:.0}" }
        press: { command: "sim/electrical/generator_1_toggle" }
      1:
        draw: { text: "RADIO" }
        press: { page: radio }
    encoders:
      e0:
        draw: { text: "THR", value: "sim/flightmodel/engine/ENGN_thro[0]", scale: 100.0, format: "{:.0}%" }
        turn_cw: { command: "sim/engines/throttle_up" }
        turn_ccw: { command: "sim/engines/throttle_down" }
    leds:
      b0:
        color: "#00ff00"
  radio:
    keys:
      0:
        draw: { text: "BACK" }
        press: { page: main }
"##;

    #[test]
    fn parses_and_validates_sample() {
        let p = Profile::parse(SAMPLE).expect("should parse");
        assert_eq!(p.device, Device::LoupedeckLive);
        assert_eq!(p.brightness, 0.7);
        assert_eq!(p.sim.port, 8086);
        assert_eq!(p.pages.len(), 2);
    }

    #[test]
    fn rejects_undefined_home() {
        let err = Profile::parse("home: nope\npages:\n  main: {}\n").unwrap_err();
        assert!(err.contains("home page"), "{err}");
    }

    #[test]
    fn rejects_out_of_range_key() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      12: { draw: { text: x } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("out of range"), "{err}");
    }

    #[test]
    fn rejects_bad_encoder_id() {
        let yaml = "home: main\npages:\n  main:\n    encoders:\n      e9: {}\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("invalid encoder id"), "{err}");
    }

    #[test]
    fn rejects_bad_color() {
        let yaml =
            "home: main\npages:\n  main:\n    keys:\n      0: { draw: { text: x, bg_color: blurple } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("invalid bg_color"), "{err}");
    }

    #[test]
    fn parses_bar_gauge_draw() {
        let yaml = r##"
home: main
pages:
  main:
    keys:
      0:
        draw:
          text: FUEL
          max: 46
          low: 9
          bars:
            - { value: "sim/cockpit2/fuel/fuel_quantity[0]", tag: L }
            - { value: "sim/cockpit2/fuel/fuel_quantity[1]", tag: R }
"##;
        let p = Profile::parse(yaml).expect("should parse");
        let draw = p.pages["main"].keys[&0].draw.as_ref().unwrap();
        assert_eq!(draw.bars.as_ref().unwrap().len(), 2);
    }

    #[test]
    fn rejects_invalid_dial_bindings() {
        for enc in [
            "adjust: { min: 0, max: 1, step: 1 }",
            "draw: { value: v }, adjust: { min: 0, max: 1, step: 0 }",
            "draw: { value: v }, adjust: { min: 1, max: 0, step: 1 }",
            "draw: { value: v }, adjust: { min: 0, max: 1, step: .nan }",
            "draw: { value: v }, adjust: { min: 0, max: 1, step: 1 }, turn_cw: { command: c }",
        ] {
            let yaml = format!("home: main\npages:\n  main:\n    encoders:\n      e0: {{ {enc} }}");
            assert!(Profile::parse(&yaml).unwrap_err().contains("adjust"), "{enc}");
        }
    }

    #[test]
    fn positions_require_a_selector_and_distinct_display_type() {
        for draw in [
            "positions: [A, B]",
            "value: s, positions: []",
            "value: s, positions: [A]",
            "value: s, positions: [A, ' ']",
            "value: s, positions: [A, B], format: '{}'",
            "value: s, positions: [A, B], standby: s2",
            "value: s, positions: [A, B], lit_color: green",
            "value: s, positions: [A, B], icon: radio",
            "value: s, positions: [A, B], bars: [{value: fuel}], max: 100",
        ] {
            let yaml = format!("home: main\npages:\n  main:\n    keys:\n      0: {{ draw: {{ {draw} }} }}");
            let err = Profile::parse(&yaml).unwrap_err();
            assert!(err.contains("positions"), "{err}");
        }
    }

    #[test]
    fn rejects_bars_without_max() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { bars: [ { value: a } ] } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("positive `max`"), "{err}");
    }

    #[test]
    fn rejects_too_many_bars() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { max: 1, bars: [ { value: a }, { value: b }, { value: c } ] } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("1 or 2"), "{err}");
    }

    #[test]
    fn rejects_bars_combined_with_value() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { value: v, max: 1, bars: [ { value: a } ] } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("cannot be combined"), "{err}");
    }

    #[test]
    fn rejects_multichar_bar_tag() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { max: 1, bars: [ { value: a, tag: LEFT } ] } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("single character"), "{err}");
    }

    #[test]
    fn rejects_max_without_bars() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { text: x, max: 46 } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("require `bars`"), "{err}");
    }

    #[test]
    fn rejects_unknown_icon() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { icon: enginee } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("unknown icon"), "{err}");
    }

    #[test]
    fn rejects_hold_combined_with_press() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { hold: { command: a }, press: { command: b } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("cannot be combined"), "{err}");
    }

    #[test]
    fn rejects_non_command_hold() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { hold: { page: main } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("must be a command"), "{err}");
    }

    #[test]
    fn parses_toggle_on_key() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { value: v, lit_color: red }, press: { on: a_on, off: a_off } }\n";
        let p = Profile::parse(yaml).expect("should parse");
        let press = p.pages["main"].keys[&0].press.as_ref().unwrap();
        assert!(matches!(press, Action::Toggle { on, off } if on == "a_on" && off == "a_off"));
    }

    #[test]
    fn rejects_toggle_without_value() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { draw: { text: x }, press: { on: a, off: b } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("needs a `draw.value`"), "{err}");
    }

    #[test]
    fn rejects_toggle_on_encoder() {
        let yaml = "home: main\npages:\n  main:\n    encoders:\n      e0: { press: { on: a, off: b } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("keys only"), "{err}");
    }

    #[test]
    fn rejects_page_action_to_missing_page() {
        let yaml = "home: main\npages:\n  main:\n    keys:\n      0: { press: { page: ghost } }\n";
        let err = Profile::parse(yaml).unwrap_err();
        assert!(err.contains("undefined page"), "{err}");
    }
}
