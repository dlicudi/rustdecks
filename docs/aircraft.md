# Aircraft guide

[Getting started](../README.md) · [Systems map](#systems-map) · [A320neo](#toliss-a320neo) · [737-800](#boeing-737-800) · [General aviation](#general-aviation)

All eight profiles open on **Flight**. Press **b6** for Systems, **b1** for
Flight or **b0** for the main directory. Its first seven tiles match **b1**
through **b7** in order. In the [terminal dashboard](controls.md#terminal-dashboard),
**F1** through **F8** stand in for **b0** through **b7**.

## Systems map

Read each row from left to right. Every tile in this directory opens a page.
The side knobs retain their normal bindings. Press **b6** to return from any
of these destinations.

| Aircraft | Top row | Middle row | Bottom row |
|---|---|---|---|
| [ToLiss A320neo](../examples/toliss-a320neo.yaml) | EFIS · F/CTL · ECAM · STATUS | ELEC · AIR · HYD · PRESS | RAMP · DOORS · PUSH · LIGHTS |
| [Stock 737-800](../examples/boeing-737-800.yaml) | EFIS · F/CTL · ANNUN · STATUS | ELEC · AIR · HYD · PRESS | RAMP · DOORS · PUSH · LIGHTS |
| [C172 G1000](../examples/cessna-172.yaml) | G1000 · F/CTL · ENG · STATUS | ELEC · MASTER · FUEL · WX | RAMP · DOORS · PED · LIGHTS |
| [Baron 58](../examples/beechcraft-baron-58.yaml) | GPS · F/CTL · ENG · STATUS | ELEC · ICE · FUEL · WX | RAMP · DOORS · PED · LIGHTS |
| [Cirrus SR22](../examples/cirrus-sr22.yaml) | FMS · F/CTL · ENG · STATUS | ELEC · ICE · FUEL · WX | RAMP · DOORS · GCU · LIGHTS |
| [Cirrus SF50](../examples/cirrus-sf50.yaml) | FMS · F/CTL · ENG · STATUS | ELEC · ICE · FUEL · PRESS | RAMP · DOORS · WX · LIGHTS |
| [Lancair Evolution](../examples/lancair-evolution.yaml) | FMS · F/CTL · ENG · STATUS | ELEC · AIRFRAME · FUEL · PRESS | RAMP · DOORS · WX · LIGHTS |
| [Robin DR401](../examples/robin-dr401.yaml) | FMS · F/CTL · ENG · STATUS | ELEC · AIRFRAME · FUEL · WX | RAMP · DOORS · MASTER · LIGHTS |

### Using the panels

- **F/CTL** groups the flap handle and trim controls. Tap FLAPS to extend
  one stop or long-press to retract. Hold TRIM UP or TRIM DN and release to
  stop. The fixed-gear aircraft show pitch, roll and yaw inputs. On retractable
  aircraft, long-press GEAR UP or GEAR DN. HANDLE shows the lever selection.
  Check the aircraft for gear lock indications.
- **STATUS** collects extra gauges and shortcuts. On the airliners, the
  warning and caution keys here acknowledge alerts. The corresponding
  corner lamps on Flight are read-only.
- **ELEC** shows electrical readings. Tap MASTER for the power switches.
  On **LIGHTS**, use the labelled side knobs for brightness.
- **RAMP** opens ground controls. On the Baron and both Cirrus models it
  goes straight to the GROUND switches. **DOORS** uses long presses for
  opening and closing. The A320neo displays opening percentages. The other
  profiles show switch positions, so confirm actual door travel in the cockpit.
- **PUSH** uses BetterPushback on the two airliners. Plan the route in the
  plugin. Long-press START or DISCONN. Tap STOP to stop immediately. Use
  one pushback controller at a time.

## ToLiss A320neo

[Open the A20N profile](../examples/toliss-a320neo.yaml)

### Flight and FCU

![ToLiss FCU with PULL HDG, ALT, V/S and SPD next to their respective knobs](a320-fcu.png)

On **Flight**, the upper-left LEVERS cell reads both virtual thrust levers.
The two N1 readings on **Systems → STATUS** show engine fan speed.

| LEVERS | What rustdecks detected |
|---|---|
| IDLE | Both levers at zero |
| CL | Both in the climb detent |
| FLX/MCT | Both in the shared flex / maximum continuous thrust detent |
| TOGA | Both at the takeoff / go-around stop |
| MAN | Both between detents in the same manual range |
| SPLIT | Different detents or manual ranges |
| `---` | Missing, inconsistent or unsupported readings, including negative travel |

This read-only indication uses XFlightCrew's ToLiss measurements. The deck
checks the lever positions against the aircraft's lever mode. During a change,
it can briefly show dashes while the readings catch up.

Press **b3** for the **FCU**. Turn a knob to dial a target, press it or tap
its side label to push, and tap the adjacent PULL tile to pull. The top-left
tile controls A/THR. Press the upper-left knob for **FCU SET**, including
speed/Mach selection, altitude step and EXPED.

The deck can show a numeric target when the aircraft FCU shows dashes.
The A/THR lamp covers both armed and active states. Read the aircraft's
flight mode annunciator for the active mode.

### Switches, engines and transponder

![A320 exterior lights with both landing lights retracted, the strobe set to AUTO and the beacon on](a320-lights.png)

- **b2 · Switches** shows selector positions in amber. Tap a multi-position
  light or IR selector to step up and long-press to step down. LAND L and
  LAND R show RETRACT, OFF or ON. NAV shows the selected light set.
  NO SMOKING follows the switch even when AUTO and ON light the same sign.
- **b5 · Engines** shows CRANK, NORM or IGN/START on ENG MODE. Tap for
  IGN/START or long-press for NORM. Tap an engine master or fuel pump for
  ON and long-press for OFF. Reach Fuel from Engines or tap FOB KG on STATUS.
- **b7 · Transponder** opens the ToLiss controls. Tap CODE to use the keypad.
  Press the upper-left knob to clear and **b7** to return. SQUAWK on Radios
  goes directly to the keypad.

### Systems shortcuts

| Panel | Controls |
|---|---|
| EFIS | Top left sets captain ND mode, top right sets range. Tap a filter, LS or TERR. RADAR opens weather radar and windshear controls. |
| F/CTL | Tap ARM, STOW or HALF for speedbrakes. Long-press FULL. The THS readout uses positive values for nose-up. |
| ECAM | Select system pages on the tiles. The side controls include CLR and RCL. Open MORE to hold ALL or acknowledge alerts. |
| ELEC and HYD | APU GEN and the yellow electric pump are indicators. |
| AIR and PRESS | Turn the cabin temperature, pack flow and cross-bleed knobs on AIR. On PRESS, tap LDG AUTO to restore automatic landing elevation. |
| RAMP and DOORS | GPU CART connects the cart. EXT PWR switches aircraft power. Door groups and slide arming or disarming require long presses. |
| LIGHTS | EXT LT opens the exterior light switches. DISPLAYS gives each screen its own knob. WIPERS includes probe heat. |

The command and dataref names were checked against a live ToLiss 1.3.3
session. Individual control actions still need flight testing.

## Boeing 737-800

[Open the stock B738 profile](../examples/boeing-737-800.yaml)

Both the stock and Zibo 737 report `B738`. This profile follows the stock
Laminar cockpit and its xlua scripts. Automatic selection cannot distinguish
the two variants.

- **b3 · MCP** puts mode controls alongside the selected targets. Press
  the upper-left knob for MCP SET, including N1 and LVL CHG.
- **EFIS** uses the upper knobs for captain mode and range. Tap UNITS for
  hPa or long-press for inHg. The middle knobs adjust the captain's displays.
- **ANNUN** shows the captain and first officer six-packs. Tap a lamp to
  open the matching panel where available. IRS and OVHT/DET are indicators.
  Use **STATUS** for FIRE WARN and MASTER CAUT. Its fuel tiles open the
  three-tank fuel page.
- **F/CTL** provides ARM, STOW and FLT DET on the speedbrake row. Long-press
  FULL to request the upper stop. The stock aircraft handles the interlock.
- **AIR** uses a tap on PACK or ISOL to step towards HIGH or OPEN.
  Long-press to step back. On **HYD**, the lamps show pump switch settings.
  The gauges above them show actual system pressures and quantities.
- **PRESS** uses the top knobs for landing and flight altitude. On **LIGHTS**,
  the six knobs adjust the captain, first officer and centre displays.

## General aviation

### Cessna 172 SP G1000

[Open the C172 profile](../examples/cessna-172.yaml). **Systems → G1000**
opens the navigation keypad. Use **PED** for dedicated flap keys and brakes.
The lower-left radio knob tunes ADF standby. **LIGHTS** gives the panel,
avionics, pedestal and flood lights separate knobs.

**On both the C172 and Baron, pressing the Flight page THR knob or tapping
its side cell commands full throttle.** Turn it for incremental changes.

### Beechcraft Baron 58

[Open the BE58 profile](../examples/beechcraft-baron-58.yaml). The Flight
throttle and mixture knobs operate both engines. **Systems → PED** gives
each engine separate throttle, propeller and mixture knobs. On **RAMP**,
hold START to crank. Tap MAGS for BOTH or long-press for OFF. Tap a fuel
selector to step up or long-press to step down. XFEED uses the opposite tank.
BRK VALVE traps applied toe brakes. BRAKE % shows the parking brake ratio.

### Cirrus SR22

[Open the SR22 profile](../examples/cirrus-sr22.yaml). **Systems → GCU**
opens the GCU 479 controls. **FUEL** displays the selector and boost pump
state. Use **RAMP** for LEFT, RIGHT, BOOST and FUEL OFF. The two ends of
the selector travel both read OFF.

### Cirrus Vision Jet SF50

[Open the SF50 profile](../examples/cirrus-sf50.yaml). **RAMP** has the
fuel selector and engine controls. SEL + and SEL − step through LEFT, BOTH
and RIGHT. Tap IGN for RUN, long-press for OFF. START requires a long press
because it also stops the engine. **PRESS** shows cabin readings and fan
controls. Gear keys on Switches and F/CTL both require a long press.

### Lancair Evolution

[Open the EVOT profile](../examples/lancair-evolution.yaml). The lower-right
Flight knob controls propeller speed. On Engines, the lower-left knob becomes
the condition lever. **AIRFRAME** groups ice protection, bleed, door seals,
gear and flaps. **PRESS** shows cabin readings. Tap DUMP for normal pressure
or long-press to dump.

### Aerobask Robin DR401 CDI 155

[Open the DR40 profile](../examples/robin-dr401.yaml). The diesel has one
power lever. The lower-right Flight knob sets course. On Switches, ENG MSTR
can light PREHEAT. Wait for it to go out before holding START. From OFF, the
first touch turns the key to ON. **AIRFRAME** includes the held FADEC and
annunciator tests. **FUEL** shows MAIN and AUX quantities and the transfer
switch.

[Back to rustdecks](../README.md)
