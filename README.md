# rustdecks

A [Loupedeck Live](https://loupedeck.com/) controller for [X-Plane 12](https://www.x-plane.com/), written in Rust.

![ToLiss A320neo Flight page showing 8,750 ft with 5,000 ft selected, AP1 and autothrust lit](docs/preview.png)

*ToLiss A320neo, descending through 8,750 ft for 5,000 ft. The previews use
sample readings from [cargo hero](examples/hero.rs).*

## Run it

On a Mac with [RustDecks.app](docs/controls.md#mac-app) installed, open it
from Applications. It starts the controller and shows the current deck page.

### From Terminal

Load an aircraft in X-Plane 12.1.4 or later and check that the
[Web API](https://developer.x-plane.com/article/x-plane-web-api/) is enabled
under **Settings → Network**. Plug in the Loupedeck. With [Rust](https://rustup.rs/)
installed, run this from the repository root.

```sh
cargo run --release
```

The [terminal](docs/controls.md#terminal-dashboard) mirrors the deck. You
can try it with just a mouse and keyboard.

rustdecks picks a profile at startup using the aircraft's ICAO code. If it
can't find X-Plane or match the aircraft, it falls back to the SR22. Restart
after changing aircraft, or pick a profile yourself.

```sh
cargo tui examples/toliss-a320neo.yaml   # deck and terminal
cargo rd examples/cessna-172.yaml        # deck only
```

## On the deck

Every aircraft starts on Flight. Button **1** brings you back there.
**4** is always Radios and **6** is always Systems.

| Cessna 172 · Radios | Boeing 737-800 · Systems |
|---|---|
| ![COM1 with the fractional digits underlined and COM2 with the whole MHz underlined](docs/cessna-radios.png) | ![737 Systems menu with EFIS, flight controls, overhead and ground panels](docs/737-systems.png) |

On the Cessna above, the top left knob tunes the `.225` in `119.225`.
Push the knob and it tunes the `119` instead. Tap the frequency to swap
it with `121.700`.

The Loupedeck knobs push but they don't pull. On the [A320 FCU](docs/aircraft.md#flight-and-fcu)
there's a **PULL** key beside each knob that needs one.

If you use XFlightCrew, hold **CREW** to talk to the copilot or **ATC**
to transmit. The rest of the flight controls work without it.

[Button map](docs/controls.md) · [Connection problems](docs/controls.md#connection-problems)

## Aircraft

- **ToLiss** — [A320neo](examples/toliss-a320neo.yaml)
- **Laminar Research** — [737-800](examples/boeing-737-800.yaml),
  [Cessna 172 SP G1000](examples/cessna-172.yaml),
  [Baron 58](examples/beechcraft-baron-58.yaml),
  [Cirrus SR22](examples/cirrus-sr22.yaml),
  [Vision Jet SF50](examples/cirrus-sf50.yaml) and
  [Lancair Evolution](examples/lancair-evolution.yaml)
- **Aerobask** — [Robin DR401 CDI 155](examples/robin-dr401.yaml)

The 737 profile is for the stock aircraft. Zibo reports the same `B738` code.
Some of the new Systems pages still need flight testing.

The [aircraft guide](docs/aircraft.md) covers the individual panels.
To change a binding or add an aircraft, see [Writing a profile](docs/profiles.md).

## Credits

rustdecks grew out of [my cockpitdecks layouts](https://github.com/dlicudi/cockpitdecks-configs).
Thanks to Pierre Mareschal for [cockpitdecks](https://github.com/devleaks/cockpitdecks)
and [python-loupedeck-live](https://github.com/devleaks/python-loupedeck-live),
the reference for the USB protocol.

[How it works](architecture.md) · [MIT licence](LICENSE) · [Third-party notices](THIRD-PARTY-NOTICES.md)
