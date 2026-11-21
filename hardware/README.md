# openebus adapter hardware (schematic sketches)

Two variants of an eBUS adapter around an ESP32-C3-MINI-1:

| Directory | Power | Isolation |
|---|---|---|
| `bus-powered/` | USB, or the eBUS when USB is not connected | none: board ground = bus rectifier minus = USB ground |
| `usb-isolated/` | USB; the bus-side circuit takes a constant 9 mA from the bus | bus side isolated by optocouplers |

**Status: sketches. Nothing here has been built or simulated.** Part values are
calculated from datasheet figures quoted from memory; check every part against
its datasheet before ordering.

## Files

Each directory holds a KiCad 9 project (`*.kicad_sch`, `*.kicad_pro`), the
schematic as PDF, the netlist as text (`*.nets.txt`), the bill of materials
(`*.bom.csv`) and `gen.py`, which defines the circuit and generates the rest.

- `jlcparts.py` – the parts catalogue: which JLCPCB part each value stands for,
  and its footprint.
- `lib/` – footprints and 3D models from JLCPCB for the parts KiCad lacks.
- `schgen.py`, `sexpr.py` – the generator library.
- `check.sh <directory>` – regenerates a variant, runs KiCad's rule check,
  compares KiCad's netlist with the intended one and exports the PDF.

Every pin has a short stub with a net label instead of drawn wires; parts are
grouped in lettered blocks. Edits made in KiCad are lost when `gen.py` runs
again.

## Common to both

- **Bus input:** terminals, TVS, silicon bridge rectifier (polarity
  independent). The rectified bus `EBUS+` is 1 to 1.5 V below the terminals.
- **Receiver:** comparator (LM393) with hysteresis, thresholds about
  11.3 / 12.3 V at `EBUS+`, 12.3 / 13.3 V at the terminals.
- **Transmitter:** N-MOSFET with a 7.5 V Zener pulls the bus to about 9.5 V at
  the terminals. A pull-down keeps it off during reset.

| GPIO | Use |
|---|---|
| 7 | eBUS RX (high = bus HIGH) |
| 10 | eBUS TX (high = pull bus LOW, so the UART TX must be inverted) |
| 4, 5 | LEDs green, red (active high) |
| 8 | LED yellow (active low), strapping pull-up |
| 9 | BOOT button |
| 18, 19 | USB D−, D+ |
| 20, 21 | UART0 RX, TX (debug header) |
| 2 | strapping pull-up |

## Parts from JLCPCB

Every symbol has the fields `LCSC` (order number) and `MPN`; `*.bom.csv` lists
them in the column layout JLCPCB's assembly order accepts. The parts were in
stock on 2026-11-15.

JLCPCB charges a one-off fee per order for every *extended* part type; *basic*
and *preferred* parts carry no fee. The designs use basic or preferred parts
wherever one fits:

| Variant | Part types | Extended | Through-hole | Not at JLCPCB |
|---|---|---|---|---|
| `bus-powered/` | 51 | 5: module, USB-C socket, buck converter, inductor, P-MOSFET | 1: bus terminal | supercap |
| `usb-isolated/` | 33 | 3: module, USB-C socket, optocoupler | 1: bus terminal | – |

- **Through-hole parts** are stocked (as extended parts), but soldering them
  by hand avoids the fees.
- **Debug header J3** is marked DNP and not in the BOM (tier `dnp` in
  `jlcparts.py`); solder a 1x4 pin header by hand if needed.
- **Supercap:** JLCPCB only stocks a 1 F coin type (CE5R5105, e.g. C34235623)
  without a stated internal resistance. Coin types usually have tens of ohms,
  too much for the ESP's current peaks. Buy a low-resistance radial type
  (below 1 Ω) elsewhere and solder it by hand.
- **Low stock:** the module (324).
- **Footprints:** see below.

### Footprints

Every part has a footprint except the supercap C2 (depends on the part
bought). Most come from KiCad's libraries; three come from JLCPCB's own data,
fetched with easyeda2kicad and stored in `lib/openebus_jlc.pretty` (with 3D
models in `lib/openebus_jlc.3dshapes`; each project's `fp-lib-table` points
there):

| Part | Footprint |
|---|---|
| U5 ESP32-C3-MINI-1 | `openebus_jlc:WIFIM-SMD_ESP32-C3-MINI-1` |
| J1 bus terminal WJ500V-5.08-2P | `openebus_jlc:CONN-TH_2P-P5.00_WJ500V-5.08-2P` |
| L1 NR4020S2R2MT | `openebus_jlc:IND-SMD_L4.0-W4.0` |
| J2 USB-C TYPE-C-31-M-12 | `Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12` |
| SW1, SW2 TS-1088-AR02016 | `Button_Switch_SMD:SW_SPST_TS-1088-xR020` |
| D2 MB10S | `Package_TO_SOT_SMD:TO-269AA` |
| U4 LM393 | `Package_SO:SOIC-8_3.9x4.9mm_P1.27mm` |
| Q1 DMP6185SE | `Package_TO_SOT_SMD:SOT-223-3_TabPin2` |
| J3 debug header (DNP) | `Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical` |

Pin numbering, checked against JLCPCB's symbols for the same LCSC numbers:

- **CJ431:** 1 REF, 2 cathode, 3 anode (JCET datasheet, "pin connections",
  SOT-23). This is *not* TI's TL431DBZ order; the symbol used is KiCad's
  TL432DBZ, which has the CJ431 order. The similar CD431 from the same maker
  has yet another order, so don't substitute it.
- **MB10S:** 1 +, 2 −, 3/4 AC; same pad order in KiCad's TO-269AA footprint.
- **DMP6185SE:** 1 G, 2 D, 3 S, tab D; drawn with KiCad's ZXMP4A16G symbol,
  which has the same order.
- **ESP32-C3-MINI-1:** JLCPCB's pin names agree with the module datasheet
  numbering used in the schematic; the 14 unconnected pads are the NC pads.
- **TLP2355:** KiCad's TLP2310 symbol and footprint; same pin assignment
  (Toshiba datasheet rev. 10.0.A) and the same pad arrangement as JLCPCB's
  footprint (pad rows 6.3 mm apart instead of 6.5 mm).

Every connected symbol pin has a pad of the same number in its footprint
(checked by script on KiCad's netlist).

### Drop-in alternatives

Parts that fit the same footprint as the BOM part, for hand assembly (for
example from parts on hand); the BOM keeps the JLCPCB part:

| Position | BOM part | Also fits |
|---|---|---|
| J2 USB-C | TYPE-C-31-M-12 | HC-TYPE-C-16P-01A (same pads; shell slots and pegs within 0.05 mm) |
| U9 USB ESD | SRV05-4 | USBLC6-2SC6 (its pins 4/6 are tied to 3/1 inside; unconnected here) |
| D4 (bus-powered) | 1N5819WS | CUS10S30 (SOD-323, 30 V) |
| Q3–Q5 | BSS138 | BSS138LT1G, BSS138BK |
| L1 (bus-powered) | NR4020S2R2MT | FNR4030S2R2MT (pads 0.2 mm wider apart) |
| D9 red, D10 yellow | KT-0603R, NCD0603Y2 | any 0603 LED, e.g. CT-1608URC-P4, GL0603UY01 |
| D8 green | KT-0805G (0805) | an 0603 LED hand-soldered onto the 0805 pads |

Resistors and capacitors: any part of the same size, value and voltage.

The buck converter SY8089AAAC has the pinout and 0.6 V reference of the
TLV62568DBV, so either fits; the SY8089**A** restarts after a short circuit
(hiccup) instead of latching off.

### KiCad plugins

- [kicad-jlcpcb-tools](https://github.com/Bouni/kicad-jlcpcb-tools) (install
  from KiCad's Plugin and Content Manager) runs in the PCB editor: it downloads
  the JLCPCB parts database (about 1 GB download, several GB on disk), reads
  the `LCSC` fields, shows stock and tier per part, and writes Gerber, BOM and
  placement files for the order.
- [easyeda2kicad](https://github.com/uPesy/easyeda2kicad.py) fetches JLCPCB's
  own symbol, footprint and 3D model for an LCSC number, e.g.
  `easyeda2kicad --full --lcsc_id=C41349510` for the module.

The parts here were selected from the same data: the in-stock extract at
<https://cdfer.github.io/jlcpcb-parts-database/jlcpcb-components.sqlite3>.

## `bus-powered/`

Use a floating (two-prong) USB power supply while the bus is connected. A
grounded PC would tie the bus to earth.

| Block | Function |
|---|---|
| A | Bus input; divider for measuring the rectified bus voltage (GPIO0) |
| B | Constant-current supply from the bus: about 16 mA after reset, raised up to about 47 mA by PWM on GPIO6; off while USB power is present |
| C | 0.47 F supercap as energy store, 5.0 V shunt clamp (CJ431), diode power path to `VIN` from the store or USB |
| D | Start/stop switch (CJ431 and a PNP; on at about 4.4 V, off at about 3.5 V) and 3.3 V buck; USB power enables the buck directly |
| E, F | Receiver, transmitter |
| G–I | USB-C with ESD protection, ESP32-C3 module, UART0 header |

Additional pins: GPIO0 bus voltage / 11 (ADC), GPIO1 high while USB power is
present, GPIO3 `VSTORE` / 2 (ADC), GPIO6 current setpoint (PWM).

### Bus current

The bus supply is a current source of 50–100 mA for all devices, and a device
should draw the same current at HIGH (15–24 V) and LOW (9–12 V). Block B draws
a fixed current into a rail below the LOW level; the clamp burns what the ESP
does not use.

The current is `(0.6 V + I_ctl × R2) / 37.5 Ω` (R1 parallel to R46), where Q6 sinks
`I_ctl = (V_ctl − 0.65 V) / R35` and `V_ctl` is the filtered PWM. Intended use
by the firmware:

1. Start at the base current (PWM 0 %).
2. While the bus is idle, raise the current in steps and watch the HIGH level
   on GPIO0. Stop at the first small drop, well above 15 V.
3. Run about 30 mA below that point: the supply needs that surplus for the
   rising edges. Hold the value constant; re-check now and then.

At 16 mA and 5 V the ESP gets about 65 mW after the buck, less than a
WiFi-connected ESP32-C3 needs on average (about 75 mW in modem sleep), and far
less than while connecting (about 300 mW) or in transmit bursts (over 1 W).
The supercap covers the peaks (about 1.7 J usable between the comparator
thresholds); it takes about two and a half minutes to charge before the ESP
starts.

What the cheaper parts cost in power: the LM393 draws 0.4 to 1 mA and the
start/stop switch about 0.25 mA, together 2 to 4 mW of that budget. A
low-power comparator (extended part) would get most of it back.

### Open questions

- How much current the bus supply of the heating system can spare.
- Firmware: current calibration, WiFi power save, reduced transmit power,
  pausing work when `VSTORE` gets low. The provisioning access point and
  firmware updates need about 300 mW, so on a weak bus they only work on USB.
- Behaviour of the current source on bus edges (check with an oscilloscope),
  and its dissipation: up to 0.8 W in Q1 at 24 V and 47 mA.
- The start/stop switch uses the CJ431 as a comparator at a low current;
  check its thresholds on the bench.
- No backup if the 5.0 V clamp fails (supercap and buck are rated 5.5 V / 6 V).
- No fuse at the bus terminals.

## `usb-isolated/`

| Block | Function |
|---|---|
| A–C | Bus input, receiver, transmitter (bus side) |
| D | Isolation: two TLP2355 optocouplers (delay at most 250 ns); bus-side 5 V supply: constant-current source from the bus and shunt regulator (CJ431) |
| E | USB-C with ESD protection |
| F | 3.3 V regulator for the ESP (AMS1117) |
| G, H | ESP32-C3 module, UART0 header |

Nothing crosses the barrier except light. Without power on the ESP side the
LED of the transmit optocoupler is dark, its output is low and the transmitter
is off. The bus side lives from the bus: it draws about 9 mA (0.6 V / R1), the
same at HIGH and LOW and also while USB is unplugged; the shunt regulator burns
what the comparator and optocouplers do not use (they need up to 7 mA).

The second half of the LM393 lights the receive optocoupler while the bus is
HIGH, so `EBUS_RX` is high for bus HIGH, as in the other variant. The
comparator's reference is the 2.5 V of the CJ431.

### Board

`pcb.py` generates `openebus-adapter-usb.kicad_pcb` (run it after `gen.py`):
2 layers, 64 x 42 mm, **placed but not routed**.

- Left: USB-C on the bottom edge, ESP32-C3 module with its antenna on the
  top edge (no copper on any layer under and beside the antenna), buttons on
  the left edge, LEDs, regulator, debug header (DNP).
- Middle: a 5 mm strip without copper; U6/U7 straddle it (5.1 mm between
  their pads).
- Right: bus terminal on the right edge (wire entry outwards), receiver at
  the top next to U7, transmitter next to U6, current source below.
- Zones on both layers: `GND` left, `GND_ISO` right (no vias yet; add
  stitching vias when routing).
- Rules (project file and `openebus-adapter-usb.kicad_dru`): JLCPCB
  2-layer limits with margin; net classes `Power`, `Bus`, `BusPower`
  (0.5 mm tracks for power); **5 mm clearance between any bus-side and
  logic-side copper** (rule `isolation`, checked by DRC).
- Small resistors, capacitors and LEDs show their designator on the
  fabrication layer only, to keep the silkscreen readable.

Running `pcb.py` again overwrites the board, routing included. After
routing, carry schematic changes over with KiCad's "Update PCB from
Schematic"; the footprints are linked to the schematic symbols by UUID, which
`gen.py` derives deterministically (they only change when parts are added or
removed in `gen.py`).

### Open questions

- What the transmit optocoupler's output does while the 5 V supply ramps up
  (bus being plugged in): a short pulse on the transmitter is not ruled out.
  Check with an oscilloscope.
- Whether the bus can spare the 9 mA.
- Q2 dissipates up to 0.17 W at 24 V (SOT-23).
- The creepage across the optocouplers (5 mm) and the board layout decide
  what the isolation withstands.
- The AMS1117 needs about 4.4 V at its input: a long or thin USB cable can
  drop the supply below that during transmit bursts.
- No fuse at the bus terminals or on USB power.

## Both: still to measure

Receive and transmit delays for `ARBITRATION_ADVANCE_US`, and the edge shape
of the transmitter on a real bus.
