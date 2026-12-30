# rustdecks

rustdecks connects a [Loupedeck Live](https://loupedeck.com/) to
[X-Plane 12](https://www.x-plane.com/). Tune a radio, dial an altitude or
reach an overhead switch without moving the cockpit camera. The controller
runs as a single Rust program and includes profiles for eight aircraft.

[Quick start](#quick-start) · [Aircraft](#aircraft) · [Controls](#controls) · [Troubleshooting](#troubleshooting) · [Write a profile](docs/profiles.md)

![ToLiss A320neo Flight page with four amber instruments, green AP1 and autothrust lights, and six knob readouts](docs/preview.png)

*ToLiss A320neo with sample readings. The centre shows the aircraft flying at
243 kt and 8,750 ft. The right-hand knobs show the selected 220 kt and 5,000 ft.*

## Quick start

1. Install [stable Rust](https://rustup.rs/) and load an aircraft in **X-Plane 12.1.4 or later**.
2. Check **Settings → Network**. The built-in [X-Plane Web API](https://developer.x-plane.com/article/x-plane-web-api/)
   must be reachable from the computer running rustdecks.
3. Connect a Loupedeck Live over USB, or use the terminal dashboard with a
   keyboard and mouse. Start rustdecks from the repository root.

```sh
cargo run --release
```

The dashboard opens and rustdecks selects a profile using the aircraft's ICAO
code. Check the aircraft and connection status before operating any controls.
If X-Plane is unavailable or no profile matches, rustdecks loads the **SR22**.
Restart rustdecks after changing aircraft.

**Try the navigation first.** Press **b6** on the deck or **F7** in the terminal
to open Systems. Tap **STATUS** at the top right, then press **b1** or **F2**
to return to Flight. Press **q** or **Esc** to quit the dashboard.

### Choose a profile yourself

| Task | Command |
|---|---|
| Open the dashboard with a specific aircraft | `cargo tui examples/toliss-a320neo.yaml` |
| Run the USB deck without the dashboard | `cargo rd examples/cessna-172.yaml` |
| Validate a profile offline | `cargo check-profile examples/boeing-737-800.yaml` |

These [Cargo shortcuts](.cargo/config.toml) work from this checkout. After
the release build, `./target/release/rustdecks` starts the dashboard directly.
Pass `tui` followed by a profile path to select an aircraft, or just the path
to run without the dashboard.

## Aircraft

Each ICAO code links to its YAML profile. The [aircraft guide](docs/aircraft.md)
maps the Systems tiles and explains the controls specific to each aircraft.

| Aircraft | Profile | On the deck |
|---|---|---|
| ToLiss A320neo | [A20N](examples/toliss-a320neo.yaml) | FCU push and pull, thrust detents, EFIS, ECAM and overhead panels |
| Laminar Boeing 737-800 | [B738](examples/boeing-737-800.yaml) | MCP, captain EFIS, six-pack annunciators, bleed air and hydraulics |
| Laminar Cessna 172 SP G1000 | [C172](examples/cessna-172.yaml) | G1000, pedestal, ADF and panel dimmers |
| Laminar Beechcraft Baron 58 | [BE58](examples/beechcraft-baron-58.yaml) | GPS and independent throttle, propeller and mixture controls for each engine |
| Laminar Cirrus SR22 | [SR22](examples/cirrus-sr22.yaml) | GCU 479, fuel selection and ice protection |
| Laminar Cirrus Vision Jet SF50 | [SF50](examples/cirrus-sf50.yaml) | Engine start, autothrottle, gear and cabin pressure |
| Laminar Lancair Evolution | [EVOT](examples/lancair-evolution.yaml) | Turboprop instruments, condition lever, bleed air and door seals |
| Aerobask Robin DR401 CDI 155 | [DR40](examples/robin-dr401.yaml) | Diesel preheat, FADEC test and auxiliary fuel transfer |

**Check the variant.** The stock 737 and Zibo share `B738`. The supplied profile
targets Laminar's stock aircraft. The C172 profile targets the G1000 cockpit.
Profile validation checks the YAML and page links. The new systems panels still
need flight testing in each simulator aircraft.

## Controls

The eight round buttons run left to right. White marks the current section.
**b0** opens the directory and **b1** always returns to Flight.

| b0 | b1 | b2 | b3 | b4 | b5 | b6 | b7 |
|---|---|---|---|---|---|---|---|
| Directory | Flight | Switches | AP / FCU / MCP | Radios | Engines | Systems | Transponder |

| C172 · Radios | 737-800 · Systems |
|---|---|
| ![Radio panel with COM1 in fine mode, COM2 in coarse mode and standby frequencies above active frequencies](docs/cessna-radios.png) | ![737 Systems directory with EFIS, flight controls, annunciators, status, overhead and ground panels](docs/737-systems.png) |

- **Flight** shows airspeed, magnetic heading, altitude and vertical speed.
  Tap a reading for Systems or a mode lamp for the autopilot panel. The two
  corner warning lamps are read-only.
- **Autopilot** uses the upper-left knob push or SET cell to open additional
  settings. Press **b3** to return. On Flight, that same knob varies by aircraft.
  **On the C172 and Baron, pushing the THR knob or tapping its side label
  commands full throttle.**
- **Radios** pairs each COM or NAV frequency with its nearest knob. Turn to
  tune the amber standby frequency. Push the knob or tap its side label to
  change the underlined digits. Coarse tuning expires after ten idle seconds.
  Tap the tile to swap with the green active frequency. Long-press COM to
  put 121.500 in standby. Tap SQUAWK to edit the transponder code.
- **Systems** has twelve navigation tiles. **F/CTL** opens flight controls,
  **STATUS** brings up the gauges and **LIGHTS** opens the lighting controls.
  Press **b6** to return from a panel. The side knobs keep their own functions.

Three dots mark a long press. Hold for at least **0.5 seconds**, then release.
A **HOLD** action runs while you keep the key down and stops on release.

### Terminal dashboard

The dashboard mirrors the USB deck and works on its own. **Dashboard inputs
operate the connected simulator**, even without a Loupedeck.

| Control | Keyboard or mouse |
|---|---|
| Tap the three rows of tiles | `1 2 3 4` · `5 6 7 8` · `A S D F`, or click a tile |
| Hold a tile or trigger a long press | Hold the left mouse button on the tile, then release |
| Press a round button | **F1** through **F8**, or click an LED |
| Select and turn a knob | **↑ ↓** select, **← →** turn, or scroll over a knob |
| Push a knob | **Enter**, **Space** or click its cell |

### Optional plugins

- **XFlightCrew** adds push-to-talk on Flight, Autopilot and Radios. Hold
  **CREW** for the copilot or **ATC** for the radio. The icons light while
  active. **XFC PANEL** on Radios toggles the plugin panel.
- **BetterPushback** powers **Systems → PUSH** on the A320neo and 737.
  Use one pushback controller at a time.

The standard flight and radio controls communicate directly with X-Plane.

## Troubleshooting

| Symptom | What to check |
|---|---|
| Wrong aircraft at startup | Load the aircraft first, then restart or specify the YAML file with `cargo tui`. |
| Dashboard works but the deck is dark | Quit rustdecks and run `cargo probe`. It lights the buttons, draws sample tiles and listens for input for 15 seconds. |
| All live readings are missing | Run `cargo simprobe` to watch indicated airspeed for ten seconds. Check the Web API settings and port. |
| One reading is missing | Check the aircraft variant and any required plugin. Test the exact dataref with `cargo simprobe`, for example `cargo simprobe sim/cockpit2/gauges/indicators/altitude_ft_pilot`. |

By default rustdecks listens for X-Plane's UDP beacon, then tries `127.0.0.1`
if it hears none. Automatic selection and `simprobe` use port `8086`. For a
different host or port, set `sim.host` and `sim.port` in the YAML and launch
that profile explicitly. The dashboard reconnects when the deck or simulator
returns.

## Profiles and development

Start with the [YAML guide](docs/profiles.md) and [demo profile](examples/demo.yaml).
The [architecture notes](architecture.md) cover the Rust event loop, USB driver,
WebSocket connection and display updates.

```sh
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo hero
```

`cargo hero` regenerates the Flight preview with sample readings. `cargo preview`
writes individual tile examples to `/tmp/pg-shots/`.

## Credits and licence

Pierre Mareschal's [python-loupedeck-live](https://github.com/devleaks/python-loupedeck-live)
provided the USB protocol reference. His [cockpitdecks](https://github.com/devleaks/cockpitdecks)
inspired the page model and controls. Several profiles started as
[cockpitdecks-configs](https://github.com/dlicudi/cockpitdecks-configs) layouts.

The code is [MIT licensed](LICENSE). See [third-party notices](THIRD-PARTY-NOTICES.md)
for attribution and the licences for D-DIN, B612, Segment7 and Font Awesome.
