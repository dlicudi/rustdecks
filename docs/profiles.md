# Writing a rustdecks profile

A profile is a YAML file that maps Loupedeck Live controls to X-Plane.
A **dataref** supplies a reading such as altitude. A **command** asks
X-Plane to do something, such as turn the heading dial one step.

[First profile](#first-profile) · [Control layout](#control-layout) · [Actions](#actions) · [Displays](#displays) · [Knobs](#knobs)

## First profile

Save this as `my-deck.yaml` in the repository root. It starts on a page
with an altitude reading and a heading knob. Tap the altitude tile to see
the battery voltage. Press the first round button to return.

```yaml
device: loupedeck-live
brightness: 0.7
sim: { host: auto, port: 8086 }
home: flight

leds:
  b0: { color: orange, press: { page: flight } }

pages:
  flight:
    keys:
      0:
        draw:
          text: ALT
          value: sim/cockpit2/gauges/indicators/altitude_ft_pilot
          format: "{:.0} ft"
        press: { page: electrical }
    encoders:
      e1:
        draw:
          text: HDG
          value: sim/cockpit2/autopilot/heading_dial_deg_mag_pilot
          format: "{:.0}"
        turn_cw: { command: sim/autopilot/heading_up }
        turn_ccw: { command: sim/autopilot/heading_down }

  electrical:
    keys:
      0:
        draw:
          text: BAT
          value: "sim/cockpit2/electrical/battery_voltage_indicated_volts[0]"
          format: "{:.1} V"
        press: { page: flight }
```

Run these commands from the same directory.

```sh
cargo check-profile my-deck.yaml
cargo tui my-deck.yaml
```

The first command should report two pages with `flight` as the home page.
It checks the structure, control IDs, colours and page links offline. The dashboard
connects to X-Plane when available. In the dashboard, press **1** to change
pages and **F1** to return. Turning HDG changes the simulator's heading target.

For a larger example see [demo.yaml](../examples/demo.yaml). To adapt an
aircraft, copy its [existing profile](../examples/) and pass the filename
explicitly while testing.

## Control layout

| YAML | Hardware | Numbering |
|---|---|---|
| `keys` | 12 centre tiles | `0` to `3` across the top, `4` to `7` in the middle, `8` to `11` at the bottom |
| `encoders` | Six knobs and their side cells | `e0` to `e2` down the left and `e3` to `e5` down the right |
| `leds` | Eight round buttons | `b0` to `b7` from left to right |

- `home` names the initial page in `pages`. The default brightness is `0.7`,
  with a range of `0.0` to `1.0`.
- Set `aircraft` to the ICAO type code to participate in automatic selection.
  At startup rustdecks scans `examples/*.yaml` in filename order and uses the
  first valid profile with a matching code. Matching ignores case.
- The default `sim.host` is `auto`. Set a hostname or IP and `sim.port` for
  a specific simulator, then launch that profile by filename.
- Top-level `encoders` and `leds` apply to all pages. A page entry replaces
  the entire binding for that ID. For example, `e0: {}` clears an inherited
  knob on one page. An LED accepts a fixed `color` and a `press` action.

For the shared aircraft layout, keep Flight as `pfi`, the directory as
`index` and the [round button assignments](controls.md) in place.
Give the active section a white button. Use `systems` for navigation and
`status` for the gauge panel.

## Actions

| Action | Result |
|---|---|
| `{ page: electrical }` | Open a page declared in this profile. |
| `{ command: sim/autopilot/heading_up }` | Press and release an X-Plane command. |
| `{ set-dataref: sim/cockpit2/switches/landing_lights_on, value: 1 }` | Write a number to a writable dataref. |
| `{ on: sim/electrical/battery_1_on, off: sim/electrical/battery_1_off }` | Choose a command from the current reading of the key's `draw.value`. |

A key with only `press` acts on touch. Add `long_press` to choose the action
on release. A press lasting at least 500 ms selects `long_press`. Omit
`press` to ignore shorter taps. Use `hold` alone with a command to keep it
active from touch to release, as with a starter or push-to-talk key.

The `on` and `off` pair works on keys only. If the scaled reading is at
least 0.5, the key sends `off`. Otherwise it sends `on`. Until a reading
arrives, the key does nothing.

## Displays

A key or encoder can have a `draw` block. Use numeric datarefs and quote
indexed paths like `"sim/cockpit2/fuel/fuel_quantity[0]"` in inline YAML.
An unindexed numeric array normally supplies its first element.

| Field | Behaviour |
|---|---|
| `text` | Label on a tile or beside a knob. |
| `value` | Dataref to read. Use `name[i]` to select element `i` of an array. |
| `scale`, `offset` | Display `raw × scale + offset`. Defaults are 1 and 0. |
| `format` | One placeholder with optional precision and units, such as `"{}"`, `"{:.0}"`, `"{:.1} V"` or `"{:.0}%"`. A string without a placeholder is literal. |
| `dash_below` | Show dashes below a threshold in scaled units. |
| `positions` | Ordered labels indexed from zero after scaling, such as `[RETRACT, "OFF", "ON"]`. Readings between stops or outside the list show dashes. |
| `lit_color` | Show an annunciator bar that lights at a scaled value of 0.5 or higher. |
| `standby` | Add a standby frequency above the active `value`. Both use the same scaling and format. |
| `bars`, `max`, `low` | Draw one or two vertical gauges, each with a `value` and optional one-character `tag`. Set a positive `max`. Below `low` the gauge turns amber, below half of `low` it turns red. |
| `icon` | Use a [supported name](../src/render.rs) such as `engine`, `radio` or `map`, or a Font Awesome hex code like `f072`. |
| `accent` | Add a narrow colour bar along the bottom edge. |
| `text_color`, `bg_color` | Set foreground and background colours where supported by the renderer. Use a named colour or a quoted hex value like `"#26c"` or `"#2266cc"`. |

Use `positions` with at least two labels and a numeric `value`. Leave out
`format`, `standby`, `bars`, `icon` and `lit_color` on that display.
For a paired fuel gauge, see the `bars` entries in the
[SR22 profile](../examples/cirrus-sr22.yaml).

### Automatic readouts

When `format` is omitted, two specific datarefs have custom behaviour.

- `sim/cockpit2/autopilot/airspeed_dial_kts_mach` follows
  `sim/cockpit2/autopilot/airspeed_is_mach`. It shows whole knots or Mach
  to two decimal places.
- `AirbusFBW/throttle_input` combines elements 0 and 1 with
  `AirbusFBW/THRLeverMode` to show the [ToLiss lever position](aircraft.md#flight-and-fcu).
  Index the dataref explicitly for an individual numeric lever reading.

## Knobs

Use `turn_cw` and `turn_ccw` for clockwise and anticlockwise actions.
A knob push and a tap on its side cell both invoke `press`.

### Radio tuning

Add `turn_cw_coarse` and `turn_ccw_coarse` to make a push or side tap
switch between fine and coarse steps. The selection expires independently
on each knob after ten seconds without activity. Changing pages clears it.

On the radio tile, put `tune: e0` alongside `draw` to underline the digits
controlled by knob `e0`. Use `press` for the frequency swap. See the
`radios` page in the [C172 profile](../examples/cessna-172.yaml) for the
COM and NAV command pairs.

### Selectors and dimmers

Use `adjust` in place of turn actions to step the writable dataref in
`draw.value`. For example, this entry under `encoders` adjusts an instrument
dimmer by five percentage points per detent.

```yaml
e0:
  draw:
    text: PANEL
    value: "sim/cockpit2/switches/instrument_brightness_ratio[0]"
    scale: 100
    format: "{:.0}%"
  adjust: { min: 0, max: 1, step: 0.05 }
```

Limits and step use raw units, before display scaling. Set a positive step
no larger than the range. Turns are ignored until a reading is in range.
Fast turns accumulate while the display follows X-Plane's actual reading.

## Checking a change

```sh
cargo check-profile examples/toliss-a320neo.yaml
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
```

`cargo hero` rebuilds the five deck previews in `docs/` from the aircraft
profiles. The [example](../examples/hero.rs) supplies the readings and draws
the case around the actual display buffers. Neither X-Plane nor a deck is
needed. `cargo preview` writes individual tiles to `/tmp/pg-shots/`.

[Back to rustdecks](../README.md) · [Aircraft guide](aircraft.md) · [Architecture](../architecture.md)
