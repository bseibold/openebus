# openebus adapter hardware

eBUS adapters with an ESP32, the bus side galvanically isolated from the
rest. The main designs are the two Raspberry Pi Zero HATs; the standalone USB
boards they are derived from hold the circuit descriptions.

| Directory | Module | Bus-side supply | Isolation | State |
|---|---|---|---|---|
| `basic-rpi0/` | ESP32-C3-WROOM-02 | from the bus: constant 9 mA | LTV-217 optocouplers | schematic and routed board; DRC without errors |
| `plus-rpi0/` | ESP32-C6-MINI-1 | from USB or the Pi: the isolator's integrated isolated DC/DC converter; no supply current from the bus | CA-IS2631HA digital isolator with isolated power | schematic and routed board; two DRC errors open (U5's courtyard over hole H3) |
| `rpi0-enclosure/` | | | | 3D-printable case for both HATs: one lid, a standalone base, a base with the Pi Zero below, a wall plate |
| `basic/` | ESP32-C3-WROOM-02 | from the bus; variant `dcdc`: from USB (isolated DC/DC converter) | LTV-217 optocouplers | standalone, 45 × 45 mm: schematic and routed board (board not yet updated to the LTV-217, the `dcdc` option and the screw holes) |
| `plus/` | ESP32-C6-MINI-1 | from USB | CA-IS2631HA | standalone: schematic; board placed (not routed) for the previous isolation (CA-IS3721CLS + B0505S), not yet updated |

Both HATs (65 × 30 mm, uHAT size) run on their own from USB, or on a Pi Zero,
which then powers them, talks to the adapter firmware over its UART and can
flash the module. **Use on a Pi is not supported yet:** neither the firmware
nor the daemon supports the Pi's UART connection so far. Outline, holes, connectors, buttons and LEDs are at the
same places on both, so one enclosure fits either. See
[Raspberry Pi Zero HATs](#raspberry-pi-zero-hats).

**Status: nothing here has been built.** Only the transmitter stage and the
bus-side supply of `basic/` have been simulated (`sim/`). Part values are
calculated from datasheet figures; check every part against its datasheet
before ordering. The firmware has untested board files for the HATs,
written from the schematics (features `board-basic-rpi0-r0`,
`board-plus-rpi0-r0`; the latter also fits `plus/`; the suffix is the board
revision, r0 until a board is released); CI does not build them. `basic/`
has none (its LED is on IO4).

**Design goals.**

- **basic** (`basic/`, `basic-rpi0/`) is meant to be cheap to order from
  JLCPCB *and* easy to solder by hand. Every part is a JLCPCB basic or
  preferred part except where nothing fee-free exists (module, USB-C socket;
  the bus terminal and the Pi socket are through-hole and can be
  hand-soldered to avoid their fees), and every package can be
  hand-soldered: 0603 passives, SOT-23, SOD-123/323, SOIC/SOP, the WROOM-02
  module (castellated edge, exposed pad reachable through thermal vias).
  Keep it that way when changing it.
- **plus** (`plus/`, `plus-rpi0/`) prefers fee-free parts too, but not at
  any cost: an extended part is fine where it buys something (size,
  function, no bus current). It uses 0402 passives, an LGA/bottom-pad module
  and similar, so it is meant for machine assembly, not hand soldering.

The parts that cost a fee are listed in
[Parts that cost a fee](#parts-that-cost-a-fee).

## Files

Each directory holds a KiCad 10 project (`*.kicad_sch`, `*.kicad_pro`,
`*.kicad_pcb`), the schematic as PDF, the netlist as text (`*.nets.txt`), the
bill of materials (`*.bom.csv`, and `*.<variant>.bom.csv` per assembly variant, in JLCPCB's
layout), the same parts for ordering from LCSC (`*.lcsc.csv`, `*.<variant>.lcsc.csv`:
upload at lcsc.com/bom; quantities for one board), `gen.py`, which defines the circuit and
generates the schematic, netlist and BOMs. Board files (`*.kicad_pcb`) are
edited in KiCad only (see [Board](#board-basic)).

- `jlcparts.py` – the parts catalogue: which JLCPCB part each value stands for,
  and its footprint (`PARTS` for basic; `PARTS_PLUS` for plus, which
  overrides the resistors and small capacitors with 0402 parts).
- `lib/` – footprints and 3D models from JLCPCB for the parts KiCad lacks.
- `schgen.py`, `sexpr.py` – the generator library.
- `check.sh <dir>` (`basic-rpi0`, `plus-rpi0`, `basic`, `plus`) – regenerates
  the schematic, runs KiCad's rule check, compares KiCad's netlist with the
  intended one and exports the PDF.
- `check_decoupling.py <dir>` – measures the decoupling capacitors in the
  saved board (see [Decoupling](#decoupling)).
- `sim/txsim.py`, `sim/supplysim.py` – ngspice simulations of the
  transmitter with its time limit and of basic's bus-side supply.
- `basic-rpi0/gen.py` – basic as a Raspberry Pi Zero HAT (imports `basic/gen.py`).
- `plus-rpi0/gen.py` – plus as a Raspberry Pi Zero HAT (imports `plus/gen.py`).
- `rpi0-enclosure/` (both HATs), `basic/enclosure/`, `plus/enclosure/` –
  3D-printable cases (`enclosure.py` generates STEP and STL files from the
  board files).

Every pin has a short stub with a net label instead of drawn wires; parts are
grouped in lettered blocks. Schematic edits made in KiCad are lost when
`gen.py` runs again.

## Raspberry Pi Zero HATs

`basic-rpi0/` and `plus-rpi0/` take the circuit of their standalone board
(`gen.py` imports `../basic/gen.py` or `../plus/gen.py`, which switch on
`HAT` when imported; see [`basic/`](#circuit-basic) and [`plus/`](#plus)
for the circuit) and add block K (the Pi's header) and block L (the Pi's
signals and power).

### Connection to the Pi (blocks K, L, both boards)

The hardware side only: neither the firmware nor the daemon supports use on
a Pi yet.

- **J3**, the Pi's 40-pin header as a 2×20 female socket (C2977589, 8.5 mm
  high, through-hole, soldered by hand), on the board's back. Used: 5 V
  (2, 4), all eight GND pins and GPIO4/14/15/17 (7, 8, 10, 11). I2C and the
  other GPIOs are left open. Leave J3 off for the
  [standalone case](#enclosure-rpi0-enclosure).
- **UART:** the Pi's UART (GPIO14 TXD, GPIO15 RXD) to the ESP32's UART0: the
  Pi talks to the adapter firmware the way a USB host does.
- **EN and BOOT:** GPIO17 drives EN and GPIO4 BOOT, so the Pi can also reset
  and flash the module (esptool). The Pi's default pulls fit: GPIO4 pulls
  BOOT up; GPIO17 pulls down (about 50 kΩ), which against R29 (470 kΩ) holds
  EN at about 0.3 V (0.4 V at a 65 kΩ pull-down; low is below about 0.8 V):
  the ESP32 stays off until the Pi drives GPIO17 high. Without the Pi, R29
  pulls EN up and the ESP32 starts about 50 ms after USB power (R29 × C13).
- **1 kΩ in each line** (R49–R52) limits the current when only one side is
  powered and when the BOOT button (SW2) pulls against GPIO4 or the RESET
  button (SW1, on EN) against GPIO17.
- **Power from both sides, neither feeding the other:**
  - The Pi's 5 V feeds VBUS through a Schottky diode (1N5819WS; D10 on
    basic-rpi0, D11 on plus-rpi0). USB never feeds the Pi.
  - USB feeds VBUS through a P-FET (Q6, AO3401A, basic part; drain at
    `USB_VBUS`, source at VBUS). Its gate is on `PI_5V`, pulled to GND by R53
    (100 kΩ). Without the Pi, Q6 is on and USB feeds VBUS with almost no drop.
    With the Pi, Q6 is off and its body diode blocks VBUS from the USB port,
    so the Pi never powers a host, hub or charger through USB.
  - No ideal-diode controller is fee-free at JLCPCB (LM66100, MAX40200,
    TPS2116 are extended parts); Q6 and R53 are basic.
- **Not supported:** powering from USB with the Pi attached. The unpowered
  Pi's pins clamp to its 3.3 V rail and pull EN and BOOT low through R51/R52.

### Board (both)

65 × 30 mm with 3 mm corner radii (uHAT size), M2.5 holes H1–H4 (no copper)
and J3 as in KiCad's uHAT template (J3 pin 1 at 8.37 / 4.77 mm from the top
left corner); the bottom edge steps back 1 mm from x 108.35 to 137.45 under
the module's antenna. 2 layers, fills `GND` and `GND_ISO` on both; design
rules and net classes as for the standalone board (`PI_5V`, `USB_VBUS` in
`Power`). Both are routed.

Everything the enclosure touches is at the same place on both boards
(`rpi0-enclosure/enclosure.py` stops if not): outline, holes, J1, J2, J3,
the buttons and the light guides. Front is the bottom edge in KiCad.

- **Left edge:** USB-C J2 between the holes, its ESD protection U9 and Q6
  beside it.
- **Back edge (top in KiCad), left to right:** J3 on the back; the LED row
  (x 120.5, 124.0 and 127.5 at y 77.8: plus-rpi0 D9 red, D10 yellow, D8
  green; basic-rpi0 D9 only, at 120.5); RESET SW1 at 132.525 / 77.675 and
  BOOT SW2 at 139.5 / 77.675, pressed through levers in the lid.
- **Front edge:** the module, antenna down over the step, with its keep-out
  zone; the terminal block J1 at 153.34 / 94.3 on the bus side, wires leaving
  to the front.
- **Isolation barrier:** U6/U7 (basic-rpi0, at x 142.2) or U6 (plus-rpi0,
  at x 139.5) straddle it; the bus side lies to the right.
- **Light guides:** F.Cu rule areas "light guide wall top/bottom/left/right"
  and "light guide divider 1/2" mark the walls of the lid's light guides
  around the LEDs (frame x 118.52–129.48, y 76.2–79.4, walls 0.5 mm;
  cells 2.96 × 2.2 mm at 3.5 mm pitch). They keep footprints, pads and vias
  out; tracks and fills may pass under the walls (the walls stop 0.1 mm
  above the board). The enclosure script takes the walls from these areas:
  change them on both boards, then rerun it.
- Test pads on the back.

KiCad's DRC (with schematic parity, no unconnected items):

| Board | Errors | Warnings |
|---|---|---|
| `basic-rpi0` | none | J1's silkscreen over D2's pad (2); U3, U5, J1 differ from their library footprints |
| `plus-rpi0` | U5's courtyard (which includes the antenna keep-out) overlaps hole H3 and its NPTH | silkscreen J1 / D1 overlap (2); U5, J1 differ from their library footprints |

`check_decoupling.py` flags on basic-rpi0 C21 and C23 at U8 (ground via
2.7 mm away; C23 also 2.8 mm from the pin, 7.3 mm of track) and C14 at U5
(2.2 mm from the pin); on plus-rpi0
C23 at U6 pin 11 (no own ground via).

### `basic-rpi0/`

basic with these differences:

- No variant `dcdc`: no room for PS1. Without it the supply link R3 goes too:
  the current source (Q1, R1) runs from `EBUS+` directly.
- No pull-up R26: IO2 (strapping pin, must be high at reset) is tied to +3V3.
- No pull-up R28 on BOOT: IO9's internal pull-up holds it, with the Pi's GPIO4
  (pulled up by default) as well.
- R29 470 kΩ and C13 100 nF on EN (basic: 10 kΩ, 1 µF), see above.
- A RESET button SW1 on EN (TS-1088, the same part as BOOT), as plus has.
- The red LED (D9) on IO10 (module pin 10), placed horizontally; IO3 and IO4
  carry the SPI flash (below).
- M2.5 screw holes (the Pi's).
- USB's VBUS on its own net, `USB_VBUS` (J2, U9), behind Q6.
- No ID EEPROM; the Pi's 3.3 V and ID_SD/ID_SC are left open.
- An SPI flash U11 for data, not populated (DNP), as on plus-rpi0: P25D32SH-SSH-IT
  (32 Mbit, SOP-8 150 mil, C50201867) on IO3 CS, IO7 DO, IO5 CLK, IO4 DI (module
  pins 15, 6, 4, 3; plus-rpi0 uses other GPIOs); R57 (10 kΩ 0603, DNP) holds CS
  high, C28 100 nF (DNP). The flash pins have no test pads; the spare IO0 and
  IO1 have (TP7, TP8; no TP9–TP12).
  KiCad's rule check warns twice about WP and HOLD on the regulator's output;
  harmless.

From the Pi, VBUS is about 4.65 V (5 V minus D10), above the AMS1117's
roughly 4.4 V minimum.

| Use | GPIO |
|---|---|
| eBUS RX (high = bus HIGH) | 6 (module pin 5) |
| eBUS TX (low = pull bus LOW, plain UART polarity; strapping pin, pulled up by R27) | 8 (module pin 7) |
| LED red (active high) | 10 (module pin 10) |
| tied to +3V3 (strapping) | 2 |
| BOOT button SW2, Pi GPIO4 | 9 |
| RESET button SW1, Pi GPIO17 | EN |
| USB D−, D+ | 18, 19 |
| UART0 RX, TX: Pi GPIO14 TXD, GPIO15 RXD (through R49/R50; test pads RX TP3, TX TP2 on the ESP32's side) | 20, 21 |
| SPI flash U11 (DNP): CS, DO, CLK, DI | 3, 7, 5, 4 (module pins 15, 6, 4, 3) |
| free, on test pads TP7, TP8 | 0, 1 |

Parts: 37 types, 59 parts; 29 basic, 4 preferred, 2 extended (module, USB-C
socket), 2 through-hole (bus terminal, Pi socket).

### `plus-rpi0/`

plus with these differences:

- eBUS RX on IO2 (module pin 5), TX on IO3 (pin 6) instead of IO4/IO5: no
  strapping pins. They float at reset as IO4/IO5 do; R41 still holds TX low.
  The low-power UART (RX/TX fixed to IO4/IO5) is no longer usable for eBUS;
  the firmware uses UART1 anyway.
- LEDs on IO6 bus (pad 15), IO7 network (pad 16), IO14 error (pad 19), instead
  of IO1/IO6/IO7. IO6 has its weak pull-up enabled after reset, so the green
  LED may glow faintly until the firmware drives it.
- IO8 (strapping pin, must be high for download boot) tied to +3V3 instead of
  the pull-up R27. KiCad's rule check reports one warning for it (the
  module's bidirectional pin on the regulator's output); it is harmless.
- No pull-up R28 on BOOT (IO9's internal one and the Pi's GPIO4).
- R29 470 kΩ (0402, C25790) and C13 100 nF on EN.
- USB's VBUS on its own net, `USB_VBUS` (J2, U9), behind Q6.
- The LEDs drawn left in block G, to make room for block K.
- Test pads TX/RX (TP2/TP3) on `PI_RXD`/`PI_TXD`, the Pi's side of R50/R49:
  a probe or USB-UART there sees the same 1 kΩ as the Pi.
- The Pi's HAT ID EEPROM U10 (24C32, from the Pi's 3.3 V), not populated
  (DNP), with pull-ups R54/R55 (4.7 kΩ 0402 instead of 3.9 kΩ), C27 and the
  write-protect pad TP6.
- An SPI flash U11 for data, such as more device definitions than fit into
  the firmware, not populated (DNP): P25D32SH-SSH-IT (32 Mbit, SOP-8 150 mil,
  C50201867) on IO1 CS, IO0 DO, IO5 CLK, IO4 DI. Standard SPI on the
  general-purpose controller through the GPIO matrix (up to about 40 MHz);
  WP and HOLD tied to +3V3, R57 (10 kΩ, DNP) holds CS high, C28 100 nF (DNP).
  The ESP32-C6 cannot run code from it; the firmware has no driver for it
  yet. KiCad's rule check warns about WP and HOLD on the regulator's output,
  as for IO8; harmless.

Blocks K and L are basic-rpi0's, with other references where plus already
uses them (D11 the Schottky diode). The pins are plus's (see
[`plus/`](#plus)); UART0 (IO16 TX, IO17 RX) goes to the Pi.

From the Pi, VBUS is about 4.6 V (5 V minus D11). The TLV75533P needs about
3.55 V. U6's isolated 5 V (4.67–5.43 V) is specified for 5 V at VDDP; from
4.6 V it may come out lower, which the bus side tolerates (LM393, CJ431 and
Q5's gate drive work down to about 4 V). Not yet checked on hardware.

Parts: 35 types, 55 parts; 22 basic, 4 preferred, 7 extended (module, USB-C
socket, isolator, TLV75533P, three 0402 LEDs), 2 through-hole (bus terminal,
Pi socket).

### Enclosure (`rpi0-enclosure/`)

For both HATs: one lid, two bases and a mounting plate, each fitting either
board.
Generated by `enclosure.py` from both board files like the one for
[`plus/`](#enclosure-plusenclosure):
`uv run --with build123d --with shapely --with numpy python enclosure.py --check`.
The script stops if the boards' outline, holes, J1, J2 (USB-C), J3, the
buttons or the light guides' keepout zones no longer match.

- `openebus-rpi0-lid` – one lid for both boards: the buttons (SW1 RESET at
  x 132.525, SW2 BOOT at 139.5, y 77.675) and the LEDs (x 120.5, 124.0 and
  127.5 at y 77.8: plus D9, D10, D8; basic D9 only) are at the same places
  on both. Snap-fit skirt, hold-down ridges along the free edge stretches
  (free on both boards; no posts on the board), room around the four holes
  for M2.5 screw heads, a USB-C opening in the left wall and the terminal
  block open at the front and top. Ceiling 3.8 mm (USB-C shell 3.25 mm; ESP32
  module 2.51 mm on plus, 3.2 mm on basic). Buttons: levers in the top,
  running front to back (11 × 4.6 mm tongues cut free by a 0.6 mm slot, 1 mm
  thick, the tip 2 mm behind the button, hinged towards the front, with a
  plunger 0.2 mm above the button and a dimple on top; labels engraved
  0.4 mm deep behind the tips). LEDs (print the lid translucent): three light
  guides, 2.96 × 2.2 mm cells at a 3.5 mm pitch, walls (0.5 mm, dividers
  0.54 mm) from 0.1 mm above the board up, exactly on the boards' F.Cu rule
  areas "light guide ..." (no footprints, pads or vias; tracks allowed); the
  top is thinned to 0.6 mm over the cells.
- `openebus-rpi0-base` – standalone. The board rests on a ledge (none under
  the antenna notch) and on bosses under the four holes. For a board without
  the 40-pin socket J3 (leave it off when ordering for this enclosure): 3 mm
  below the board for the through-hole solder tails. Screwing the board down
  is optional: M2.5 × 5 self-tapping into the bosses (2.2 mm holes), or
  heat-set inserts with `BOSS_HOLE = 3.6` and M2.5 × 4; without screws the
  lid holds it. 69.6 × 34.6 × 11.6 mm with the lid.
- `openebus-rpi0-base-pi` – with a Raspberry Pi Zero (any model with the
  65 × 30 mm outline) below the board. The Pi sits on four bosses, the board
  on the Pi's header (its 2.5 mm plus the 8.5 mm socket) and on a ledge along
  the front wall (0.8 mm under the board, none at the antenna notch and the
  holes). Screwless, or with 11 mm M2.5 standoffs (female–female) between Pi
  and board, M2.5 × 8 from below through the bosses and the Pi into them;
  the board is not screwed down, the lid holds it. Assembly: the Pi first,
  front first and tilted under the ledge; then standoffs and screws; then the
  board pressed onto the header. A Pi with the board already on it does not
  pass the ledge (it would have to slide 0.8 mm forward at the end; the base
  has 0.6 mm play). Openings for mini HDMI, both micro USB, the micro SD card
  and the camera cable; vent slots (see cooling below).
  69.6 × 34.6 × 23.6 mm with the lid.
- Both bases: half-round ribs on the inner walls centre the board, in opposite
  pairs (front and back at x 106 and 150, left and right end at y 75; the
  left end has USB-C in the middle, the front the antenna notch), at the
  board's height only, with a lead-in on top. They press 0.05 mm against the
  board's edge (`RIB_PRESS`); the walls give. Too tight or too loose for a
  material: change `RIB_PRESS`.
- The Pi base has the same ribs for the Pi, from the floor to its top
  surface, between its port openings: front and back at x 128 and 161, ends
  at y 74.5.
- `openebus-rpi0-plate` – mounting plate for either base. The base snaps into
  its rim (2.5 mm high, bumps into grooves near the base's bottom, as the lid
  onto the base) and stands on pads under its walls, 3 mm above the plate's
  floor. Screwed to a wall through two countersunk holes (5.0 mm, heads up
  to 9.4 mm) for 4–4.5 mm screws, e.g. into 6 mm wall plugs (x 110.5 and
  154.5, under the base: mount the plate, then snap the base in), or stuck on
  with double-sided tape (flat underside, 73.1 × 38.1 mm). Adds 5.5 mm to the
  height. The air gap is open between the pads on all
  sides, so the Pi base's floor vents still breathe.
- Cooling (Pi base, passive): the Pi fills the footprint (0.3 mm to the
  walls), so the space below it and the space above it are separate. Below:
  12 floor slots over the plate's air gap (which works as a chimney on a
  wall). Above: slots in both end walls between the Pi and the board; air
  comes in through the port openings at the front. The back wall would not
  help: the header and J3 stand right behind it. Not measured; check the
  temperature under load (`vcgencmd measure_temp`).
- The Pi's port openings fit the sockets (0.4 mm all round), not the plugs'
  overmoulds: the micro USB sockets stick out about 1 mm past the Pi's edge,
  1.3 mm from the outer face, less than the plugs' bare shell (about 2 mm).
  Mini HDMI sticks out only 0.2 mm and takes only plugs with at least 2.1 mm
  of bare shell. SD card and camera cable: 13 mm wide slots from 0.3 mm below
  the Pi's top surface (2.3 mm and 2.7 mm high).

`--assembly` also writes STEP files for viewing: `openebus-plus-rpi0-assembly`
and `openebus-basic-rpi0-assembly` (the board with its 3D models from KiCad,
the Pi Zero, the standoffs, the Pi base and the lid) and
`openebus-rpi0-base-pi-assembly` (the Pi base, the Pi Zero and the plate; the
full assemblies include the plate too). The Pi Zero
is the detailed model `rpi0-enclosure/raspberry-pi-zero-2-w.step` (from
wiki.geekworm.com), with its board (1.6 mm thick in the model) replaced by a
1.0 mm one, and the 40-pin header it lacks added; its camera connector is
drawn open, so it reaches 0.5 mm into the right wall. Without that file the
Pi is drawn as the boxes `--check` uses. `--check` itself always uses the
boxes.

`--explode` writes `openebus-plus-rpi0-exploded` and
`openebus-basic-rpi0-exploded`: the same parts with every 3D model of the
board and the Pi, moved apart in z (plate, Pi base, Pi Zero, standoffs,
board, lid). `--web` writes the same groups, and those of the standalone
enclosure (plate, base, board, lid), as Draco-compressed GLB files to
`rpi0-enclosure/web/` for the browser view there (three.js; the standalone
board without J3), which the project's GitHub Pages site serves as
`enclosure/`, with the STL and STEP files as downloads
(`tools/pages/build_enclosure.py`); it needs `npx` for gltf-transform.
Rerun it after changing the enclosure or the boards, and commit the files.

`--check` tests each board's 3D models' bounding boxes in both bases with its
lid and, for the Pi base, the Pi Zero (board 1.0 mm, connectors as generous
boxes) and the standoffs; it names the key parts without a 3D model, which it
cannot check. The Pi's port positions (HDMI, USB, PWR at 12.4, 41.4, 54.0 mm
from the left edge; SD card and camera connector at the ends) are from the Pi
Zero's mechanical drawing, how far the sockets stick out from a rough
measurement: check them against a real Pi before printing a batch.

## Parts from JLCPCB

Every symbol has the fields `LCSC` (order number) and `MPN`; `*.bom.csv` lists
them in the column layout JLCPCB's assembly order accepts. The parts were in
stock on 2026-11-15.

JLCPCB charges a one-off fee per order for every *extended* part type; *basic*
and *preferred* parts carry no fee. The design uses basic or preferred parts
wherever one fits. basic-rpi0: 37 part types, 2 extended (module, USB-C
socket), 2 through-hole (bus terminal, Pi socket). `basic/`: 35 part types,
2 extended, 1 through-hole (bus terminal); the `dcdc` variant adds a second
through-hole part (PS1).

- **Through-hole parts** are stocked (as extended parts), but soldering them
  by hand avoids the fees.
- **Test pads** TP1–TP12 (basic; basic-rpi0 TP1–TP8) are round 1.5 mm pads on the back (tier `pad` in
  `jlcparts.py`: copper only, not in the BOM or position file); so are the
  screw holes H1–H4 (no copper). TP1–TP4: GND, TX, RX, 3V3 (UART0
  and supply for flashing); TP5, TP6: 5V_ISO, GND_ISO (bus side); TP7–TP12:
  the spare IOs (basic: 0, 1, 3, 5, 7, 10; basic-rpi0 TP7, TP8: 0, 1). Their value is the label, shown on the
  back silkscreen in place of the designator (`key=` in `part()` names the
  catalogue entry).

### Parts that cost a fee

JLCPCB charges a one-off fee per order for each *extended* part type and
assembles through-hole parts at extra cost (or solder them yourself). From
the generated BOMs:

| Variant | Part | Ref | LCSC | Tier | Why no fee-free part |
|---|---|---|---|---|---|
| `basic/` | ESP32-C3-WROOM-02-N4 | U5 | C2934560 | extended | no module is basic/preferred |
| `basic/` | USB-C socket TYPE-C-31-M-12 | J2 | C165948 | extended | no fee-free USB-C socket |
| `basic/` | bus terminal WJ500V-5.08-2P | J1 | C8465 | through-hole | hand-solder it |
| `basic/` `dcdc` | + isolated converter B0512S-1WR3 | PS1 | C7465188 | through-hole | no fee-free isolated converter exists |
| `basic-rpi0/` | ESP32-C3-WROOM-02-N4 | U5 | C2934560 | extended | as `basic/` |
| `basic-rpi0/` | USB-C socket TYPE-C-31-M-12 | J2 | C165948 | extended | as `basic/` |
| `basic-rpi0/` | bus terminal WJ500V-5.08-2P | J1 | C8465 | through-hole | hand-solder it |
| `basic-rpi0/` | Pi socket 2×20, 8.5 mm (2.54-2*20) | J3 | C2977589 | through-hole | hand-solder it; leave it off for the standalone case |

plus and plus-rpi0 use extended parts on purpose (module, isolator,
regulator, 0402 LEDs; see their parts lists); their BOMs carry the tier of
every part. `check.sh` prints the tier count per BOM; update this table when
it changes.

### Footprints

Most footprints come from KiCad's libraries; some come from JLCPCB's own
data, fetched with easyeda2kicad and stored in `lib/openebus_jlc.pretty` (with
3D models in `lib/openebus_jlc.3dshapes`; the project's `fp-lib-table` points
there):

| Part | Footprint |
|---|---|
| U5 ESP32-C3-WROOM-02 | `openebus_jlc:ESP32-C3-WROOM-02` (KiCad's footprint, thermal vias 0.7/0.3 mm instead of 0.6/0.2 mm) |
| J1 bus terminal WJ500V-5.08-2P | `openebus_jlc:CONN-TH_2P-P5.00_WJ500V-5.08-2P` |
| J2 USB-C TYPE-C-31-M-12 | `Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12` |
| SW1, SW2 TS-1088-AR02016 | `Button_Switch_SMD:SW_SPST_TS-1088-xR020` |
| J3 Pi socket 2×20 (HATs) | `Connector_PinSocket_2.54mm:PinSocket_2x20_P2.54mm_Vertical` |
| U4 LM393 | `Package_SO:SOIC-8_3.9x4.9mm_P1.27mm` |
| TP1–TP12 test pads | `TestPoint:TestPoint_Pad_D1.5mm` |

Pin numbering, checked against JLCPCB's symbols for the same LCSC numbers:

- **CJ431:** 1 REF, 2 cathode, 3 anode (JCET datasheet, "pin connections",
  SOT-23). This is *not* TI's TL431DBZ order; the symbol used is KiCad's
  TL432DBZ, which has the CJ431 order. The similar CD431 from the same maker
  has yet another order, so don't substitute it.
- **BAV99:** 1 anode, 2 cathode, 3 middle (SOT-23); KiCad's `Diode:BAV99`.
- **ESP32-C3-WROOM-02:** numbered per the module datasheet: 1 3V3, 2 EN,
  3–8 IO4–IO9, 9 GND, 10 IO10, 11 RXD0, 12 TXD0, 13 IO18, 14 IO19, 15 IO3,
  16 IO2, 17 IO1, 18 IO0, 19 exposed pad (GND); same numbers as KiCad's
  `RF_Module:ESP32-C3-WROOM-02` footprint.
- **LTV-217:** KiCad's FODM217A symbol (1 anode, 2 cathode, 3 emitter,
  4 collector) and `Package_SO:SOP-4_4.4x2.6mm_P1.27mm`. JLCPCB's footprint
  has pin 1 diagonally opposite, hence a 180° rotation offset for the
  position file. CTR rank B: 130–260 % at 5 mA.

Every connected symbol pin has a pad of the same number in its footprint
(checked by script on KiCad's netlist).

### Drop-in alternatives

Parts that fit the same footprint as the BOM part, for hand assembly (for
example from parts on hand); the BOM keeps the JLCPCB part:

| Position | BOM part | Also fits |
|---|---|---|
| J2 USB-C | TYPE-C-31-M-12 | HC-TYPE-C-16P-01A (same pads; shell slots and pegs within 0.05 mm) |
| U9 USB ESD | SRV05-4 | USBLC6-2SC6 (its pins 4/6 are tied to 3/1 inside; unconnected here) |
| Q5 | BSS138 (C7420339) | any BSS138 make (the circuit tolerates thresholds up to 2.0 V and 6 Ω at 4.5 V); not the 2N7002 or 2N7002K, whose threshold may reach 2.5 V |

Resistors and capacitors: any part of the same size, value and voltage.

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

## Decoupling

Each decoupling capacitor is drawn next to the part it serves and carries a
field `Placement` ("at U*x* pin *n*"); the sheets carry the placement rule:
within 2 mm of that pin, the ground side straight to the ground plane with a
via next to the pad, the smallest value closest to the pin. `gen.py` writes
the list as `<project>.decoupling.csv` (cap, supply net, ground net, pins
served).

KiCad has no placement-constraint feature for this (its DRC cannot check a
distance between two parts), so the hint is a plain symbol field: "Update PCB
from Schematic" copies it to the footprint, where it shows in the Properties
panel when the capacitor is selected. To see a hint on the board itself, tick
the field's "Show" box in the footprint properties and put it on a layer such
as `F.Fab` (not the silkscreen).

`python3 check_decoupling.py basic-rpi0` reads that list and the saved board (save
in KiCad first; the board is only read) and prints, per capacitor and pin:

| Column | Meaning |
|---|---|
| gap | pad edge to pad edge, capacitor supply pad to the pin (mm) |
| track | shortest copper path along tracks and vias between the two pads; `zone` if they only meet through a fill, `-` if not connected |
| ground | path from the ground pad to the nearest ground via; `zone d` if a ground fill joins the pad, `d` being the distance to the nearest ground via |

It marks a line `CHECK` when the gap exceeds 2 mm, the track 5 mm or the
ground via 1.5 mm (change with `--max-gap`, `--max-track`, `--max-via`), when
the capacitor sits on the other side of the board, or when a larger capacitor
is closer to a pin than a smaller one. The exit status is 1 if any line is
marked. Bulk capacitors at the through-hole converter of `basic/`'s `dcdc`
variant (C20, C22 at PS1) are measured too; a few millimetres more are
acceptable there.

## Circuit (`basic/`)

The circuit of `basic/` and `basic-rpi0/`; the HAT's differences are listed
under [`basic-rpi0/`](#basic-rpi0).

| Block | Function |
|---|---|
| A–C | Bus input, receiver, transmitter (bus side) |
| D | Isolation: two LTV-217 phototransistor optocouplers |
| E | USB-C with ESD protection |
| F | 3.3 V regulator for the ESP (AMS1117) |
| G | ESP32-C3 module |
| H | Test pads (UART0, supplies of both sides, spare IOs), four M3 screw holes (no copper) |
| I | Variant `dcdc` only: isolated 5 V → 12 V converter feeding the current source |
| J | Bus-side 5 V supply: constant-current source (Q1, Q2, 9 mA from `CS_IN`) and shunt regulator (CJ431) |

- **Bus input:** terminals, TVS (SMF24CA), bridge rectifier of two BAV99
  (polarity independent, as in `plus/`). The rectified bus `EBUS+` is one
  diode drop (0.7 to 0.9 V) below the terminals. While the transmitter pulls
  the bus LOW, one diode of each BAV99 carries the bus current plus the 9 mA
  supply: up to about 110 mA, 100 mW per package (rated 215 mA, 250 mW).
- **Receiver:** comparator (LM393) with hysteresis, thresholds about
  11.8 / 12.8 V at `EBUS+`, about 12.6 / 13.6 V at the terminals (divider
  of basic parts 200k / 51k / 1M, as in `plus/`; the comparator output pulls
  up to 5 V here, hence the lower falling threshold). The
  comparator's reference is the 2.5 V of the CJ431. The second half of the
  LM393 lights the receive optocoupler while the bus is LOW; its
  phototransistor then pulls `EBUS_RX` low against 2k2, so `EBUS_RX` is high
  for bus HIGH.
- **Transmitter:** N-MOSFET with a 7.5 V Zener (MM1W7V5, SOD-123) pulls the
  bus to about 9.5 V at the terminals. A pull-down keeps it off during reset.
- **Transmit time limit (C25, D4):** the gate drive is coupled through
  47 nF (time constant 47 ms with R24 + R25 = 1 MΩ); D4 resets the
  capacitor whenever the drive is low, through R43 within 0.1 ms, well
  inside one stop bit. Without it, a stuck transmitter (firmware fault)
  would leave D7 dissipating up to 0.75 W (100 mA bus current), which a
  SOD-123 only survives with about 3 cm² of copper. Same circuit in
  `plus/`.
- **Q5 is a BSS138**, and the circuit is sized for the spread between its
  many makers (threshold 0.5–2.0 V, on-resistance at 4.5 V 1.2–6 Ω), not
  for one datasheet. The BOM orders C7420339 (hongjiacheng: 0.8–1.6 V,
  3 Ω max).

**Transmitter simulation** (`sim/txsim.py`, ngspice; bus supply 100 mA
current-limited, 24 V; Q5 swept over the BSS138 spread):

| Case | Result |
|---|---|
| 40 back-to-back 0x00 bytes (the protocol needs at most 17: 16 data bytes + CRC; each holds the bus LOW for 9 of 10 bits) | bus stays below 10.8 V in every LOW bit, for every make |
| Drive stuck high | bus released (above 15 V) after 10–70 ms; Q5 fully off after 35–110 ms |
| On the way off | Q5 passes the linear region: up to 1.4 W for 20–30 ms, 12–19 mJ, once per fault |

The first version (470 nF / 100 kΩ, 2N7002) failed this: with a 2.5 V
threshold the stop bits did not reset C25 fully and the transmitter stopped
pulling the bus LOW from the 4th 0x00 byte on. The linear-region pulse is
within what a SOT-23 MOSFET tolerates once by estimate (no maker gives
single-pulse data for 20–30 ms at 14 V for every BSS138); check it on the
bench with a stuck transmitter.

Nothing crosses the barrier except light. Both optocoupler LEDs are dark while
the bus is idle (HIGH) and light only for LOW bits (about 5 % of the time on an
idle bus, about 15 % with heavy traffic). The edges that arbitration is timed
by (start bits, falling) are the phototransistors' turn-on edges, a few µs;
the slower turn-off (estimated 10–20 µs) only lengthens LOW bits. The
transmit phototransistor is an emitter follower from `+5V_ISO` into 2k2 that
drives the transmitter's gate. Its LED hangs from `+3V3` (560R) into
`EBUS_TX` (IO8), so a low pin lights it: the UART runs in its normal
polarity, idle high keeps the LED dark. IO8 is a strapping pin with a 10k
pull-up (R27), so the transmitter also stays off through reset, boot and
flashing; without power on the ESP side the LED is dark as well. The bus side lives from the bus: it draws about 9 mA (0.6 V / (R1 +
R48), two basic 33R in series), the same at HIGH and LOW and also while USB is
unplugged; the shunt regulator burns what the comparator and optocouplers do
not use (they need up to about 7.6 mA at bus LOW while transmitting, U8's
1 mA minimum included). R2 (22k) carries Q2's base current; simulated
(`sim/supplysim.py`) over the MMBT5401's hFE spread (60–240), the source
delivers 8.8–9.6 mA into `+5V_ISO` from 8 to 23 V at `EBUS+`, and the bus
current stays between 9.1 and 10.6 mA. The first value, 100k, starved Q2's
base at bus LOW: 4–7 mA with a low-gain part.

### Variant `dcdc`

KiCad 10 design variant on the same board. The current source is fed from
`CS_IN`, which one of two 0 Ω links connects: R3 to `EBUS+` (default) or R4
to PS1 (B0512S-1WR3, 5 V → 12 V, isolated, through-hole, with C20/C22). Q1's
emitter is on `CS_IN` too: left on `EBUS+`, it would conduct from the bus
into the current source. In `dcdc` the current source draws its 9 mA from
PS1 instead of the bus (also the
converter's minimum load: 108 mW of 1 W), and the bus only feeds the divider
R19/R20 (at most 0.1 mA). Without USB the bus side is off. 12 V leaves the
current source headroom above the 5 V shunt regulator, so the receiver and
its reference stay unchanged. Cost: one through-hole part (or its fee) and
about 1.1 USD.

In the schematic, PS1, C20, C22 and R4 are DNP in the default build; the
variant entries switch them (and R3) over. Select the variant in KiCad's
toolbar, or pass `--variant dcdc` to `kicad-cli` (BOM, netlist, position
file). `gen.py` writes `openebus-adapter-basic.dcdc.bom.csv` for it. Only
the DNP flag changes per variant; the parts stay in the default BOM's
schematic fields but not in `openebus-adapter-basic.bom.csv`.

| Use | GPIO |
|---|---|
| eBUS RX (high = bus HIGH) | 6 (module pin 5) |
| eBUS TX (low = pull bus LOW: plain UART polarity, no inversion; strapping pin, pulled up by R27, so the transmitter is off through reset and flashing) | 8 (module pin 7) |
| LED red (active high) | 4 (module pin 3) |
| strapping pull-up | 2, 8 |
| BOOT button | 9 |
| USB D−, D+ | 18, 19 |
| UART0 RX, TX | 20, 21 (test pads) |
| free, on test pads TP7–TP12 | 0, 1, 3, 5, 7, 10 |

## Board (`basic/`)

`openebus-adapter-basic.kicad_pcb`: 2 layers, 45 x 45 mm with 2 mm corner
radii, four M3 holes and a 6 x 29 mm notch (1 mm corner radii) under the
module's antenna and its keep-out zone, being
placed by hand in KiCad (not routed). Fills on both layers: `GND` on the
logic side (left, and the top middle around the regulator), `GND_ISO` on the
bus side, 1 mm apart, and none between the pad rows of U6/U7. The
previous 64 x 42 mm board lies to the right of the outline on the same sheet,
for reference.

**The board file is edited in KiCad and is the source of truth.** Carry
schematic changes over with KiCad's "Update PCB from Schematic"; the
footprints are linked to the schematic symbols by UUID, which
`gen.py` derives deterministically (they only change when parts are added or
removed in `gen.py`).

- The ESP32-C3 module's antenna sits on the left edge; its footprint
  carries a keep-out zone (no copper on any layer under and 5 mm beside the
  antenna).
- The isolation only keeps the grounds of bus and USB apart: both sides are
  low voltage, it is no safety barrier and needs no creepage distance. The
  dcdc converter PS1 has 0.8 mm between its input and output pins anyway.
  The two sides' copper only needs the normal clearance; keep the `GND` and
  `GND_ISO` fills apart, with U6/U7 (4.75 mm between their pad rows) and PS1
  as the only parts across the gap.
- Rules (project file): JLCPCB 2-layer limits with margin (0.15 mm
  track/clearance, 0.3/0.5 mm via drill/diameter, 0.3 mm copper to edge).
  Net classes: `Default` 0.25 mm tracks, 0.2 mm clearance; `Power`
  (`VBUS`, `+3V3`, `GND`) 0.5 mm; `BusPower` (`EBUS_A/B`, `EBUS+`, `CS_*`,
  `TX_Z`, `+12V_ISO`, `+5V_ISO`, `GND_ISO`) 0.4 mm with 0.25 mm clearance.
  Patterns need the sheet prefix (`/GND`). Vias 0.6/0.3 mm, 0.8/0.4 mm for
  stitching and heat; router widths 0.15 to 1.0 mm.
- U3 (AMS1117) heat: `+3V3` pours on both layers around its tab (priority
  over the ground fills, solid pad connection) and 10 vias 0.6/0.3 mm around
  the tab, none inside it (open vias in the pad wick solder and make hand
  soldering harder). TP4 is to move out of that area.
- Silkscreen: designators 0.8 mm high, 0.15 mm stroke (below JLCPCB's
  1 mm guideline, readable in practice), each clearly next to its own part.
  Where no unambiguous spot exists the designator stays on the fabrication
  layer only (e.g. the 0603 row under the module, Q1/Q2).

### Enclosure (`basic/enclosure/`)

A 3D-printable two-part case, 49.6 × 49.6 × 18.2 mm, generated by
`enclosure.py` from the board file like the one for `plus/`:
`uv run --with build123d --with shapely --with numpy python enclosure.py --check`.
STEP files in board coordinates, STL files in print orientation (base on its
floor, lid on its top), no supports needed. Closing (tongue, skirt, six snap
bumps), ledge and ridges work as described for [`plus/`](#enclosure-plusenclosure).

- **Holding the board:** rods in the base (3.0 mm, through the 3.2 mm screw
  holes, tips 1 mm above the board and chamfered) only place it. The lid
  holds it down: ridges along the free edges, two posts on the ESP32's
  shield, the ceiling over PS1 and the front wall over the USB receptacle.
  No screws.
- **Front** (top edge in KiCad): USB-C opening with a recess for the plug's
  overmould; the terminal block stands in a cut-out open at the front and top.
- **BOOT button from the side:** SW2 (pressed from above) sits at the back
  edge. A 5 mm wide tab in the lid's back wall, cut free by 0.4 mm slots and
  marked by a dimple, is hinged at its bottom on a 0.8 mm web at the wall's
  outer face. An arm from its inner face reaches over SW2 and ends in a nub
  0.15 mm above the actuator. Pushing the tab inward tilts it about the web
  and the nub presses SW2 (about 1 mm of travel at the dimple). Below the web
  a solid strip of the lid, where the base's wall is lowered, carries it.
  The web bends about 0.1 rad: PETG is recommended; PLA should do for
  occasional use.
- **LED:** a light shroud over D9, open to the back wall, with the top 0.6 mm
  thick above it: print the lid in a translucent material (natural PETG).
- **Antenna:** no ledge or fill in the notch under the antenna.
- J2 and PS1 use the JLC models in `lib/` (PS1: the B0505S-1WR3's, same
  SIP-4 package as the B0512S-1WR3, 11.6 × 6.0 × 10.26 mm); the check includes
  DNP parts. The case is sized for PS1 (variant `dcdc`, ceiling at 10.4 mm);
  without it `Z_CEIL` could be lower.

## Open questions (`basic/`, `basic-rpi0/`)

- Optocoupler turn-off times with the chosen resistors (estimated
  10–20 µs), and the falling edge of the bus while Q5's gate ramps up with the
  phototransistor (spec: at most 10 µs). Check with an oscilloscope.
- Whether the bus can spare the 9 mA (otherwise: variant `dcdc`).
- Q2 dissipates up to 0.17 W at 24 V (SOT-23).
- The AMS1117 needs about 4.4 V at its input: a long or thin USB cable can
  drop the supply below that during transmit bursts.
- No fuse at the bus terminals or on USB power.
- Receive and transmit delays for `ARBITRATION_ADVANCE_US`, and the edge shape
  of the transmitter on a real bus.

## `plus/`

The circuit of `plus/` and `plus-rpi0/`; the HAT's differences are listed
under [`plus-rpi0/`](#plus-rpi0).

Same bus input, receiver comparator and transmitter as `basic/`, but the bus
side is powered from USB, so the adapter takes no supply current from the bus:
only the receiver's divider R19/R20 is connected to it (at most 0.1 mA at
24 V; `basic/` takes a constant 9 mA). Without USB power the whole bus side is
off; R25 holds the transmitter's gate low.

| Block | Function |
|---|---|
| A | Bus input: terminals, TVS SMF24CA, bridge rectifier of two BAV99 |
| B | Receiver: LM393 with hysteresis, 2.5 V reference CJ431 |
| C | Transmitter: BSS138 with a 7.5 V Zener, time limit C25/D4; gate driven with 5 V by the isolator |
| D | Isolation and bus-side supply: CA-IS2631HA, a digital isolator (two channels to the bus side, one back) with an integrated, regulated isolated DC/DC converter (5 V, at least 80 mA, 2.5 kV) |
| E | USB-C with ESD protection |
| F | 3.3 V regulator TLV75533P (500 mA, 0.24 V dropout at 500 mA) |
| G, H | ESP32-C6-MINI-1, BOOT and RESET buttons, three LEDs, test pads (GND, UART0 TX/RX, +3V3, VBUS) |

- **Receiver:** thresholds 12.16 V falling and 12.80 V rising at `EBUS+`
  (about 13.1 / 13.7 V at the terminals), divider 200k / 51k with 1M
  feedback and a 22k pull-up to `+5V_ISO`. These values are all basic 0402
  parts (`basic/` now uses the same divider in 0603). `EBUS_RX` is high for bus
  HIGH.
- **Transmitter:** `EBUS_TX` high
  pulls the bus LOW (UART TX inverted; `basic/` drives its LED the other way
  round and needs no inversion). The same transmit
  time limit (C25, D4) and BSS138 as in `basic/`. The isolator's output VO2
  drives C25 directly with the bus side's 5 V (4.67–5.43 V). Simulated at
  4.67 V with the weakest BSS138 make (threshold 2.0 V, 6 Ω): 40
  back-to-back 0x00 bytes keep the bus below 10.8 V. (A 3.3 V drive, as in
  the first version, does not turn such a part on at all.)
- **Isolator, CA-IS2631HA** (datasheet v1.00): `EBUS_TX` → VI2 → VO2,
  `RX_CMP` → VI1 → VO1 → `EBUS_RX`; VI3 unused (tied to GND), EN1 tied to GND.
  If an input is lost (its side unpowered), VO2 goes low (transmitter off)
  and VO1 high (bus HIGH). Pin 6 (VDDP, the converter's input) takes USB 5 V,
  pin 7 (VDDL, logic levels) +3V3; SEL on VISOIN selects 5 V. VISOIN (the bus
  side's own supply) and VISOOUT are joined on the board. Capacitors from the
  datasheet: 0.1 µF + 10 µF at VDDP and at VISOOUT, 1 µF at VDDL and at
  VISOIN, each within 2 mm of its pin.
- **Bus-side supply:** regulated (4.67–5.43 V, at least 80 mA, the bus side
  needs about 4 mA), soft start, short-circuit and thermal protection; the
  datasheet sets no minimum load. It replaces the unregulated B0505S of the
  previous version, which needed a 5–10 % load (R49), and the HT7533 for a
  separate 3.3 V rail: `+3V3_ISO` is gone. Isolation 2.5 kVrms; the package's
  creepage is 3.45 mm, so the gap between the copper of both sides under U6
  is 3.4 mm (its pad rows).
- **Footprint:** `openebus_jlc:COMM-SMD_CA-IS2631HA` from JLCPCB (easyeda2kicad),
  corrected: marked SMD instead of through-hole, a stray "VDD" text removed,
  courtyard enlarged to cover the pads.

| Use | GPIO |
|---|---|
| eBUS RX (high = bus HIGH) | 4 (LP_UART_RXD) |
| eBUS TX (high = pull bus LOW, so the UART TX must be inverted) | 5 (LP_UART_TXD) |
| LED green bus, yellow network, red error (all active high) | 1, 6, 7 |
| strapping: pull-up (download boot needs it high) | 8 |
| BOOT button | 9 |
| RESET button (EN, 10k / 1 µF) | yes |
| USB D−, D+ | 12, 13 |
| UART0 TX, RX | 16, 17 (test pads) |

IO4, IO5 and IO15 are strapping pins that float at reset (no internal pull). IO4
and IO5 only set the SDIO slave clock edges (unused), so they carry eBUS RX and
TX; R41 holds TX low until the firmware drives it. IO15 is left free.
Pin numbers from the ESP32-C6-MINI-1 datasheet v1.5 (pin table 3-1,
strapping table 4-1); the symbol and footprint are KiCad's own
(`RF_Module:ESP32-C6-MINI-1`).

### Enclosure (`plus/enclosure/`)

A 3D-printable two-part case, 53.2 × 30.1 × 18.2 mm, generated by
`enclosure.py` from the board file (outline, footprint positions):
`uv run --with build123d --with shapely python enclosure.py --check`
(`--check` tests the case against the bounding boxes of the 3D models). It
writes STEP files in board coordinates, and STL files in print orientation:
the base on its floor and the lid on its top. No supports are needed.

- **Closing:** the base's wall ends in an inner tongue. The lid's skirt slides
  over it and snaps onto six bumps (two on each long side, one on each end;
  0.35 mm high, grooves 0.1 mm larger).
- **Holding the board:** the board rests on a 0.8 mm ledge along its edges,
  with 3 mm free below for the through-hole pins. The lid holds it down with
  ridges reaching 0.8 mm onto the board's edges wherever no part is within
  0.3 mm (the whole left and right edges, most of the front, pieces of the
  back), two posts on the ESP32's shield and one on the board (at
  146.4 / 75.9), its ceiling over PS1, and its front wall over the USB
  receptacle. Each stops 0.1 mm short. The ridges follow the parts' 3D models,
  so they adapt when parts move: rerun the script after changing the board.
- **Front:** USB-C opening with a recess for the plug's overmould
  (12.6 × 7 mm). The terminal block stands in a cut-out open at the front and
  top, so its screws are reached from above.
- **Top:** pin holes with guide tubes for RESET and BOOT. A light shroud
  divided into three channels sits over the LEDs, and the top above it is
  0.6 mm thick: print the lid in a translucent material (natural PETG).
- **Antenna:** the case leaves room for the module's antenna past the board
  edge, with no plastic closer than 0.5 mm at its sides.

### Parts

32 part types: 20 basic, 4 preferred, 7 extended (module, USB-C socket,
isolator, TLV75533P, three 0402 LEDs), 1 through-hole (bus terminal).
Resistors and capacitors up to 10 µF are 0402. Exceptions: the 10 µF
capacitors on the 5 V rails are 0603, 25 V (an 0402 10 µF is only rated
6.3 V). Every 0402 LED is an extended part: swapping them for the 0603 basic
LEDs of `basic/` saves three extended-part fees.
Selected from the parts database of 2026-12-05; the module (ESP32-C6-MINI-1-H4,
4 MB, up to 105 °C) is the only C6 MINI-1 in stock (757).

### Open questions (`plus/`, `plus-rpi0/`)

- `plus/`: the board is placed, not routed, and still carries the previous isolation
  (CA-IS3721CLS, B0505S, HT7533): it needs "Update PCB from Schematic" and a
  new placement around U6. The isolation only has to keep the grounds of bus
  and USB apart (both sides are low voltage), it is no safety barrier; the
  gap between the copper of both sides is set by U6's pad rows (3.4 mm).
- `plus/enclosure/` is sized for PS1 (10.26 mm high, ceiling at 10.4 mm). Without
  it the tallest part on the board is lower: once the board is placed again,
  lower `Z_CEIL` in `enclosure.py` and rerun it.
- `plus-rpi0`: U5's courtyard, which includes the antenna keep-out, overlaps
  hole H3 (two DRC errors open): a metal screw in H3 sits within the
  keep-out.
- JLCPCB rotation offsets (`JLC_CORRECTIONS`) for the new footprints
  (SOT-23-5, the CA-IS2631HA's LGA-16, the module) are not checked yet.
- The CA-IS2631HA's datasheet (v1.00, 2023) is in Chinese only and marks its
  VDE and UL certificates as pending; JLCPCB had 8062 in stock.
- No fuse at the bus terminals or on USB power.
- Receive and transmit delays for `ARBITRATION_ADVANCE_US`.
