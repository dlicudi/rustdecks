# Controls

The eight round buttons are numbered from the left. The white light shows
which section you're in. The function keys do the same job in the terminal.

| Deck | Terminal | Page |
|---|---|---|
| b0 | F1 | Menu |
| b1 | F2 | Flight |
| b2 | F3 | Switches |
| b3 | F4 | Autopilot (FCU on the A320, MCP on the 737) |
| b4 | F5 | Radios |
| b5 | F6 | Engines |
| b6 | F7 | Systems |
| b7 | F8 | Transponder |

On **Flight**, tap any of the four instruments to open Systems, or a mode
lamp to open the autopilot. The warning and caution lamps in the corners
are read-only.

**On the C172 and Baron, pressing the THR knob on Flight or tapping its label
commands full throttle.** Turn the knob for small changes.

On **Autopilot**, press the upper-left knob or tap SET for more settings.
Press **b3** to return. On **Systems**, all twelve tiles open other pages.
Press **b6** to return to the [Systems menu](aircraft.md#systems-map).

Three dots on a key mean it has a second action. Hold for half a second
and release to trigger it. A HOLD key (e.g. trim or push-to-talk) starts
when you press it and stops when you let go.

## Radios

The amber frequency is standby. Green is active. Turn the nearest knob
to change the underlined digits in standby. Press the knob or tap its
label to switch between MHz and fractions of a MHz. After ten seconds
without tuning, the knob goes back to fine adjustment.

Tap a frequency to swap. Long-press COM1 or COM2 to put 121.500 in standby.
Tap SQUAWK to edit the transponder code.

## Mac app

Open **RustDecks** in Applications. **Automatic** waits for X-Plane to report
a supported aircraft. Use the profile menu to override it. RustDecks remembers
the selection across launches. After changing aircraft in X-Plane, click
**Stop** then **Start** to detect it again.

Minimise the window to keep the controller running. Closing the window quits
the app. Quit it before running a separate copy from Terminal.

To build a local copy, install Rust and the Xcode command line tools, then run
`./app/build.sh` from the repository root. Drag the app at the printed path
into Applications. The local build includes eight profiles, the Rust controller
and the Vue interface. Rebuild after editing the profiles. The signature is
ad hoc for local use.

## Terminal dashboard

Mouse and keyboard inputs control X-Plane even if the Loupedeck is unplugged.

| Action | Keyboard or mouse |
|---|---|
| Tap a tile | Click, or use `1 2 3 4`, `5 6 7 8` and `A S D F` for the three rows |
| Hold or long-press a tile | Hold the left mouse button, then release |
| Press a round button | F1 through F8, or click an LED |
| Turn a knob | Scroll over it, or select with ↑ ↓ and turn with ← → |
| Push a knob | Enter, Space or click its label |
| Quit | q or Esc |

## Optional plugins

- **XFlightCrew** handles push-to-talk on Flight, Autopilot and Radios.
  Hold CREW to talk to the copilot or ATC to transmit. XFC PANEL on
  Radios toggles the plugin panel.
- **BetterPushback** handles Systems → PUSH on the A320neo and 737.
  Use one pushback controller at a time.

## Connection problems

- **Wrong profile** — load the aircraft first and restart rustdecks.
  To override automatic selection, run `cargo tui examples/toliss-a320neo.yaml`
  with the path to your profile.
- **Dark deck** — quit rustdecks and run `cargo probe`. It lights the
  buttons, draws sample tiles and listens for input for 15 seconds.
- **No readings** — run `cargo simprobe` to watch indicated airspeed for
  ten seconds. Check the Web API settings and port in X-Plane.
- **One missing reading** — check the aircraft variant and any required
  plugin. Try the dataref on its own, for example
  `cargo simprobe sim/cockpit2/gauges/indicators/altitude_ft_pilot`.

rustdecks listens for X-Plane's UDP beacon, then tries `127.0.0.1` if it
hears none. Automatic selection and `simprobe` use port `8086`. For a
different host or port, set `sim.host` and `sim.port` in the YAML and
launch that profile explicitly. The dashboard reconnects when the deck
or simulator returns.

[Back to rustdecks](../README.md) · [Aircraft guide](aircraft.md)
