# rustdecks

A lean [Loupedeck Live](https://loupedeck.com/) controller for [X-Plane 12](https://www.x-plane.com/),
in Rust. A deliberately small alternative to [cockpitdecks](https://github.com/devleaks/cockpitdecks):
Loupedeck Live only, no web decks, no async runtime — ~1,900 lines and a handful
of dependencies.

![A rustdecks deck page: 7-segment flight readouts, LED annunciators, accent-barred icon keys, encoder side strips, and the round nav LEDs](docs/preview.png)

*Rendered by the bundled renderer — `cargo run --example hero`.*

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
| `text_color`, `bg_color` | `#rrggbb`, `#rgb`, or a named color |
| `lit_color` | makes the key an annunciator: a small LED bar glows this color when `value` ≥ 0.5 (dim when off), label below |
| `icon` | FontAwesome glyph name (`engine`, `radio`, …) or hex codepoint; renders as an icon key |
| `accent` | color of a thin bar across the top of the key (`#rrggbb`, `#rgb`, or a name) |

### Actions

- `{ command: <name> }` — fire an X-Plane command (momentary press+release)
- `{ page: <name> }` — switch the deck to another page
- `{ set-dataref: <name>, value: <num> }` — write a dataref
- `{ on: <command>, off: <command> }` — keys only: a switch with separate
  ON/OFF commands but no toggle. Fires `off` while the key's own `value` reads
  lit (>= 0.5 after scale/offset), `on` otherwise

Keys take `press` / `long_press`; encoders take `turn_cw` / `turn_ccw` / `press`;
LEDs take `color` / `press`.

### Shared defaults

Top-level `encoders` and `leds` are inherited by every page (a page may override
an individual id). This is how the SR22 profile puts the FCU knobs and the 8-button
pager on every page without repetition.

### Formatting

A single `{...}` placeholder with optional precision, plus surrounding text:
`"{}"`, `"{:.0}"`, `"{:.1}"`, `"{:.0} ft"`, `"{:.0}%"`. Anything without a
placeholder is printed verbatim (handy for fixed labels).

## How it works

Five modules, ~1,900 lines, no async:

- **config** — the profile schema (serde) and validation
- **device** — Loupedeck Live serial driver (WebSocket-framed binary over USB CDC)
- **render** — an in-house RGB canvas + `fontdue`, packing to the device's RGB565
- **sim** — X-Plane 12 Web API client (beacon discovery, REST id resolution, WebSocket values/commands)
- **app** — the wiring loop

Three threads — device read, sim WebSocket, main — communicate over channels.
The main thread coalesces update bursts and repaints a surface only when its
displayed *text* actually changes.

## Not included (by design)

Serial pinning, command hold (begin/end), dataref-driven LED colors, side-strip
touch, multi-value keys, an equality test for annunciators (`light when value ==
N`, needed for mode selectors), and any formula/expression engine. These were cut
to stay lean; they can be added when a real profile needs them.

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

- [B612](https://github.com/polarsys/b612) — labels and units, designed for cockpit displays.
- [Segment7](https://fontlibrary.org/en/font/segment7) by Cedric Knight — every value readout renders on this 7-segment face.
- [Font Awesome 6 Free (Solid)](https://fontawesome.com/) — nav/menu icon glyphs.
