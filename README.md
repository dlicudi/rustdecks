# rustdecks

A lean [Loupedeck Live](https://loupedeck.com/) controller for [X-Plane 12](https://www.x-plane.com/),
in Rust. A deliberately small alternative to [cockpitdecks](https://github.com/devleaks/cockpitdecks):
Loupedeck Live only, no web decks, no async runtime and a handful of dependencies.

![ToLiss A320neo Flight page with aircraft readings, mode lights, two push-to-talk keys and knob values on the sides](docs/preview.png)

*ToLiss A320neo with sample readings. Recreate the preview with `cargo hero`.*

## Requirements

- A Loupedeck Live (USB)
- X-Plane **12.1.4+** with the Web API enabled (Settings → Network → *Accept connections… / Web API*)
- Rust (stable)

## Build & run

```sh
cargo build --release

# Run a profile (this is the normal mode)
./target/release/rustdecks examples/cessna-172.yaml

# Component smoke tests
./target/release/rustdecks probe                 # Loupedeck only: light LEDs, draw, print input
./target/release/rustdecks simprobe [dataref]    # X-Plane only: subscribe to a dataref, print values
```

The simulator host is discovered via the X-Plane UDP beacon; if no beacon is
seen it falls back to `127.0.0.1`. Set `sim.host` in the profile to override.

Cargo aliases (in `.cargo/config.toml`) wrap the common commands — `cargo --list`
to see them all:

```sh
cargo rd examples/cessna-172.yaml                 # run a profile (normal mode)
cargo tui examples/cirrus-sr22.yaml               # terminal dashboard (virtual deck)
cargo check-profile examples/cirrus-sr22.yaml     # validate a profile, no hardware/sim
cargo probe                                       # Loupedeck-only smoke test
cargo simprobe [dataref]                          # X-Plane-only smoke test
```

## Shared aircraft layout

All eight aircraft start on **Flight** (`pfi`). The white round button marks
the active section. Press b0 for the directory. Its first seven tiles match
b1 through b7 in order.

| b0 | b1 | b2 | b3 | b4 | b5 | b6 | b7 |
|---|---|---|---|---|---|---|---|
| Directory | Flight | Switches | AP / FCU / MCP | Radios | Engines | Systems | Transponder |

- **Flight** shows indicated airspeed (kt), magnetic heading (degrees),
  altitude (ft) and vertical speed (ft/min). Tap a reading for Systems.
  Tap a mode lamp to open the autopilot page without changing the mode.
  The two bottom corner lamps are read-only.
- **Autopilot** is labelled FCU on the A320neo, MCP on the 737-800 and AP
  elsewhere. On this page, press the upper-left knob or tap its SET label
  for additional modes. Press b3 to return. On Flight the same knob is
  aircraft-specific. Pressing THR on the C172 or Baron commands full throttle.
- **Systems** opens a 12-tile directory. Tap **STATUS** at the top right
  for the previous gauges and shortcuts. Press **b6** to return.
- **Radios** shows amber standby above green active. Tap a frequency tile
  to swap. Press its knob or tap the side cell for coarse/fine. An amber
  line marks the selected digits. Coarse expires after ten idle seconds.
  Long-press COM to put 121.500 in standby. Tap SQUAWK to edit the code.

On Flight, Autopilot and Radios, hold the bottom-centre **CREW** headset
for the copilot or the **ATC** tower for radio. The icon lights while the
channel is active. These keys and **XFC PANEL** require the XFlightCrew
plugin. Aircraft controls go directly to X-Plane.

### Systems across the fleet

All twelve centre tiles on the **b6** directory open pages. The side knobs
keep their normal bindings. Press **b1** for Flight from any panel.

| Aircraft | Top row | Middle row | Bottom row |
|---|---|---|---|
| ToLiss A320neo | EFIS · F/CTL · ECAM · STATUS | ELEC · AIR · HYD · PRESS | RAMP · DOORS · PUSH · LIGHTS |
| Stock 737-800 | EFIS · F/CTL · ANNUN · STATUS | ELEC · AIR · HYD · PRESS | RAMP · DOORS · PUSH · LIGHTS |
| Baron 58 | GPS · F/CTL · ENG · STATUS | ELEC · ICE · FUEL · WX | RAMP · DOORS · PED · LIGHTS |
| C172 G1000 | G1000 · F/CTL · ENG · STATUS | ELEC · MASTER · FUEL · WX | RAMP · DOORS · PED · LIGHTS |
| Cirrus SF50 | FMS · F/CTL · ENG · STATUS | ELEC · ICE · FUEL · PRESS | RAMP · DOORS · WX · LIGHTS |
| Cirrus SR22 | FMS · F/CTL · ENG · STATUS | ELEC · ICE · FUEL · WX | RAMP · DOORS · GCU · LIGHTS |
| Lancair Evolution | FMS · F/CTL · ENG · STATUS | ELEC · AIRFRAME · FUEL · PRESS | RAMP · DOORS · WX · LIGHTS |
| Robin DR401 | FMS · F/CTL · ENG · STATUS | ELEC · AIRFRAME · FUEL · WX | RAMP · DOORS · MASTER · LIGHTS |

- On **F/CTL**, tap FLAPS to extend one stop or long-press to retract.
  Hold TRIM UP or DN to move and release to stop. Fixed-gear aircraft
  show pitch, roll and yaw inputs. Gear commands require a long press,
  including the SF50 and Lancair shortcuts.
- On **ELEC**, use MASTER for the power switches. **RAMP** opens the
  existing ground switches on the Baron and both Cirrus models.
  **LIGHTS** uses the side knobs for the fitted dimmers.
- On **DOORS**, hold OPEN or SHUT for at least half a second and release.
  The seven non-Airbus profiles show door switch selections. Check the
  aircraft for actual door travel. The two airliners use BetterPushback
  for **PUSH**. Use only one pushback controller at a time.
- On the stock **737-800**, the upper EFIS knobs set mode and range.
  Tap a system lamp on ANNUN to open its panel where available. Use
  STATUS for FIRE WARN and MASTER CAUT. On AIR, tap PACK or ISOL to
  step towards HIGH or OPEN and long-press to step back.

The new bindings were checked against the installed simulator definitions
and aircraft files. In-simulator operation still needs flight testing.

### ToLiss A320neo

The [A20N profile](examples/toliss-a320neo.yaml) draws on the cockpitdecks
A320neo layout and XFlightCrew's ToLiss bindings.

```sh
cargo check-profile examples/toliss-a320neo.yaml
cargo tui examples/toliss-a320neo.yaml
```

- **Flight** shows both thrust levers in the upper-left **LEVERS** cell.
  It is read-only. Open **Systems → STATUS** to see both N1 fan speeds
  and acknowledge master warnings and cautions.
- **FCU** puts each pull key beside its knob. Turn to dial, press the knob or
  touch its side cell to push. The top-left tile controls A/THR. Open
  **FCU SET** for settings and EXPED.
  Targets stay numeric even when the aircraft shows dashes. The A/THR lamp
  covers both armed and active states. Check the aircraft FMA for the mode.
- **Switches** shows selector positions in amber. Tap a light or IR selector
  to step up, long-press to step down. LAND L and R distinguish RETRACT,
  OFF and ON. NAV shows the selected light set. NO SMOKING follows the
  overhead switch even when AUTO and ON both illuminate the sign.
- **Engines and fuel** use a tap for master or pump ON and a long press for OFF.
  ENG MODE shows CRANK, NORM or IGN/START. Tap for IGN/START or long-press
  for NORM. Open Fuel from Engines or tap FOB KG on STATUS.
- **Transponder** uses the ToLiss keypad. Tap CODE to enter digits, press the
  upper left knob to clear and b7 to return.

#### Systems on the A320neo

Press **b6** to open this directory or return to it from any of its panels.
All twelve tiles here only open pages. **b1** goes straight back to Flight.

| Left | Centre left | Centre right | Right |
|---|---|---|---|
| EFIS | F/CTL | ECAM | STATUS |
| ELEC | AIR | HYD | PRESS |
| RAMP | DOORS | PUSH | LIGHTS |

- **EFIS** uses the top left knob for ND mode and the top right for range.
  Tap the map filters, LS or TERR. Open RADAR for weather radar and windshear.
- **F/CTL** has a separate long press for each gear direction and for full
  speedbrake. Tap ARM, STOW or HALF for the other positions. Hold a trim
  key to move the stabilizer and release to stop.
- **ECAM** puts the system pages on the tiles. Use the side controls for
  CLR and RCL. Open MORE to hold ALL or acknowledge a warning or caution.
- **ELEC**, **AIR**, **HYD** and **PRESS** cover power, packs, bleed air,
  hydraulics and cabin pressure. APU GEN and the yellow electric pump
  show status only. Tap LDG AUTO to restore automatic landing elevation.
- **RAMP** separates connecting the GPU cart from switching on EXT PWR.
  Long-press to open or close all doors or to arm or disarm the slides.
  **PUSH** uses BetterPushback. Long-press START or DISCONN. Tap STOP
  for an immediate stop. Use only one pushback controller at a time.
- **LIGHTS** adds exterior and cabin lights, panel dimmers and links to
  DISPLAYS and WIPERS. The six DISPLAYS knobs adjust individual screens.

Dataref and command names were checked against a live ToLiss 1.3.3 session.
The control mappings still need flight testing.

#### Reading the thrust levers

The deck checks both virtual lever positions against the aircraft's lever
mode using XFlightCrew's ToLiss A320neo measurements (`STAGE2.md`).

| LEVERS | Meaning |
|---|---|
| IDLE | Both levers at zero |
| CL | Both in the climb detent |
| FLX/MCT | Both in the shared flex / maximum continuous thrust detent |
| TOGA | Both at the takeoff / go-around stop |
| MAN | Both between detents in the same manual range |
| SPLIT | The levers are in different detents or ranges |
| `---` | Missing, inconsistent or unsupported readings, including negative travel |

This identifies lever position only. Check the aircraft FMA for the active
thrust mode.

## Profile format

A profile is one YAML file describing pages. Each page has up to 12 screen
**keys** (`0..11`), 6 **encoders** (`e0..e5`, which draw to the side strips),
and 8 round LED **buttons** (`b0..b7`). Every input may carry an `Action`; every
surface may carry a `Draw`.

```yaml
device: loupedeck-live
brightness: 0.7            # 0.0 .. 1.0
sim:
  host: auto              # "auto" = beacon discovery, or an IP/hostname
  port: 8086

home: main                # page shown at startup

pages:
  main:
    keys:
      0:
        draw:                                       # what's shown
          text: GEN                                 # static label
          value: sim/cockpit2/electrical/generator_on[0]   # live dataref ([i] indexes arrays)
          format: "{:.0}"                           # see "Formatting" below
        press: { command: sim/electrical/generator_1_toggle }   # what a tap does
      3:
        draw: { text: "RADIO →" }
        press: { page: radio }                      # switch pages

    encoders:
      e0:
        draw: { text: THR, value: sim/flightmodel/engine/ENGN_thro[0], scale: 100.0, format: "{:.0}%" }
        turn_cw:  { command: sim/engines/throttle_up }
        turn_ccw: { command: sim/engines/throttle_down }
        press:    { command: sim/engines/throttle_full }

    leds:
      b0:
        color: "#00ff00"                            # #rrggbb, #rgb, or a name
        press: { set-dataref: sim/cockpit2/switches/landing_lights_on, value: 1.0 }

  radio:
    keys:
      0:
        draw: { text: "← BACK" }
        press: { page: main }
```

### Draw fields

| field | meaning |
|---|---|
| `text` | static label (top of the cell) |
| `value` | dataref path to display; `name[i]` indexes an array element |
| `scale`, `offset` | `shown = value * scale + offset` (defaults 1, 0) |
| `format` | format string applied to the number (default `"{}"`) |
| `positions` | ordered switch labels starting at zero, e.g. `[RETRACT, "OFF", "ON"]`. Use in place of `format`. Readings between stops or outside the list show dashes. Scaling allows for floating-point noise at a stop. |
| `text_color`, `bg_color` | `#rrggbb`, `#rgb`, or a named color |
| `lit_color` | makes the key an annunciator: a small LED bar glows this color when `value` ≥ 0.5 (dim when off), label below |
| `icon` | FontAwesome glyph name (`engine`, `radio`, …) or hex codepoint; renders as an icon key |
| `accent` | color of the bar near the bottom of the key (`#rrggbb`, `#rgb`, or a name) |

### Actions

- `{ command: <name> }` — fire an X-Plane command (momentary press+release)
- `{ page: <name> }` — switch the deck to another page
- `{ set-dataref: <name>, value: <num> }` — write a dataref
- `{ on: <command>, off: <command> }` — keys only: a switch with separate
  ON/OFF commands but no toggle. Fires `off` while the key's own `value` reads
  lit (>= 0.5 after scale/offset), `on` otherwise

Keys take `press` and optionally `long_press` (500 ms), or a single `hold`
command that runs from touch to release. Three dots indicate a long press
on ordinary keys. The headset and radio tower identify the two push-to-talk
keys. Radio tiles reserve the space for frequencies and the swap arrow. Encoders take
`turn_cw`, `turn_ccw` and `press`. LEDs take `color` and `press`.

For a writable selector or dimmer, use `adjust: { min: 0, max: 1, step: 0.05 }`
in place of the turn actions. Each detent adjusts the encoder's `draw.value`
in raw dataref units, before display scaling. The step must be positive and
fit within the range. Turns are ignored until a reading is in range. Rapid
turns accumulate while the display follows the simulator's readback.

### Shared defaults

Top-level `encoders` and `leds` are inherited by every page (a page may override
an individual id). This lets Radios replace the flight knobs while keeping
the round buttons in place.

### Formatting

A single `{...}` placeholder with optional precision, plus surrounding text:
`"{}"`, `"{:.0}"`, `"{:.1}"`, `"{:.0} ft"`, `"{:.0}%"`. Anything without a
placeholder is printed verbatim (handy for fixed labels).

When `format` is omitted for `sim/cockpit2/autopilot/airspeed_dial_kts_mach`,
the deck follows X-Plane's `airspeed_is_mach` flag. It displays whole knots
or Mach to two decimal places, leaving the simulator value unchanged.

The unindexed `AirbusFBW/throttle_input` with no `format` displays the
shared detent using elements 0 and 1 and `AirbusFBW/THRLeverMode`. Use
`AirbusFBW/throttle_input[0]` or `[1]` for an individual numeric reading.

## How it works

- **config** — the profile schema (serde) and validation
- **device** — Loupedeck Live serial driver (WebSocket-framed binary over USB CDC)
- **render** — an in-house RGB canvas + `fontdue`, packing to the device's RGB565
- **sim** — X-Plane 12 Web API client (beacon discovery, REST id resolution, WebSocket values/commands)
- **app** — the wiring loop

Three threads — device read, sim WebSocket, main — communicate over channels.
The main thread coalesces update bursts and repaints a surface only when its
displayed *text* actually changes.

## Not included (by design)

Serial pinning, dataref-driven round LED colors, equality tests for
annunciators and a general formula engine.

## Credits & license

rustdecks stands entirely on the work of **Pierre M. ([devleaks](https://github.com/devleaks))**:

- [**python-loupedeck-live**](https://github.com/devleaks/python-loupedeck-live) —
  the reverse-engineered Loupedeck Live serial protocol that rustdecks' device
  layer is a Rust port of. Without it there'd be nothing to talk to the hardware.
- [**cockpitdecks**](https://github.com/devleaks/cockpitdecks) — the X-Plane
  controller that defined this whole idea: the page/encoder/LED model, the dataref
  and command vocabulary, and the icon/font choices. rustdecks is a deliberately
  lean reimplementation of a slice of cockpitdecks; for the full-featured,
  multi-deck, web-capable original, use cockpitdecks.

The shipped SR22 ([`examples/cirrus-sr22.yaml`](examples/cirrus-sr22.yaml)),
Cessna 172 SP ([`examples/cessna-172.yaml`](examples/cessna-172.yaml)), and
Baron 58 ([`examples/beechcraft-baron-58.yaml`](examples/beechcraft-baron-58.yaml)) profiles are
ported from my own cockpitdecks deck configs at
[dlicudi/cockpitdecks-configs](https://github.com/dlicudi/cockpitdecks-configs).
([`examples/demo.yaml`](examples/demo.yaml) is a minimal vocabulary demo.)

The stock Laminar Baron profile declares `BE58` for automatic selection. It
includes twin-engine instruments, independent throttle/prop/mixture knobs on
the pedestal page, AP, GPS, radios, transponder, weather, and four switch pages.
On GROUND, hold START to crank; tap MAGS for BOTH or long-press for OFF. Fuel
selectors step up on tap and down on long-press. BRK VALVE controls the valve
that traps applied toe brakes; BRAKE % shows actual pressure. Porting compromises
are documented in the YAML. Validated offline; simulator/flight testing remains.

```sh
cargo check-profile examples/beechcraft-baron-58.yaml
cargo rd examples/beechcraft-baron-58.yaml
```

The Aerobask Robin DR401 CDI 155 profile
([`examples/robin-dr401.yaml`](examples/robin-dr401.yaml)) declares `DR40`. Its
FADEC diesel has one power lever, so the sixth knob is CRS rather than MIX. To
start: ENG MSTR on, wait for PREHEAT to go out, then hold START (from OFF the
first touch only turns the key to ON). Names resolved against a live X-Plane
12.4 session; flight testing remains.

Code is MIT (see [LICENSE](LICENSE)); upstream MIT copyright notices for the
ported protocol and SR22 profile are preserved in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). Bundled fonts, each under the
SIL Open Font License with its license alongside in [assets/fonts/](assets/fonts/):

- [D-DIN](assets/fonts/D-DIN-OFL.txt) by Datto — Bold for legends and units, Condensed Bold for narrow readouts.
- [B612](https://github.com/polarsys/b612) — included in the font assets.
- [Segment7](https://fontlibrary.org/en/font/segment7) by Cedric Knight — amber instrument windows.
- [Font Awesome 6 Free (Solid)](https://fontawesome.com/) — nav/menu icon glyphs.
