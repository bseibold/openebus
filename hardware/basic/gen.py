#!/usr/bin/env python3
"""USB-powered adapter, isolated from the bus by optocouplers. Run: python3 gen.py"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from jlcparts import PARTS  # noqa: E402
from schgen import (CMP, DECOUPLING_NOTE, DZ, LED, NFET, PNP, REF431, C, R,  # noqa: E402
                    box, decouple, esp_wroom, init, part, stack, text, variant, write)

# basic-rpi0/gen.py imports this circuit under its own name: as a Pi HAT it has
# no variant dcdc (no room for PS1) and so no supply link (CS_IN is EBUS+), IO2
# tied to +3V3 instead of the pull-up R26, no pull-up R28 on BOOT (IO9 has an
# internal one, and the Pi's GPIO4 pulls up too), R29/C13 470k/100n on EN, a
# RESET button SW1, the red LED on IO10 (IO4 for the SPI flash), the Pi's M2.5
# holes, and USB's VBUS on its own net (USB_VBUS) behind a P-FET (block L
# there).
HAT = __name__ != "__main__"
CS_IN = "EBUS+" if HAT else "CS_IN"
LED_IO = "IO10" if HAT else "IO4"
if not HAT:
    init("openebus-adapter-basic", PARTS, stable_ids=True)

# ---------------------------------------------------------------- the circuit
# Two sides, joined only by the optocouplers U6 (TX) and U7 (RX):
#   logic side: VBUS (USB 5 V), +3V3, GND
#   bus side:   EBUS_A/EBUS_B terminals, EBUS+ rectified bus (about 1 V below
#               the terminals), +5V_ISO (fed from the bus), GND_ISO (= rectifier minus)
# With the logic side unpowered the LED of U6 is dark and the transmitter is off.
# Both optocoupler LEDs are dark while the bus is idle (HIGH): they light only
# for LOW bits, so the edges timed for arbitration (falling: start bits) are
# the fast turn-on edges of the phototransistors.
#
# The current source (Q1, Q2, R1, R48) is fed from CS_IN, which one of two
# links connects: R3 to the bus (default), or R4 to PS1 (variant "dcdc").
# Assembly variant "dcdc" (KiCad 10 design variant): PS1 (5 V -> 12 V isolated)
# feeds CS_IN; the bus then only feeds the divider R19/R20 (at most 0.1 mA),
# and the bus side is off without USB.

# --- A: bus input ------------------------------------------------------------
box(15, 15, 105, 95, "A  eBUS input: protection, rectifier")
part("J1", "Connector:Screw_Terminal_01x02", "eBUS", 45, 40, {1: "EBUS_A", 2: "EBUS_B"})
stack(45, 60, [("D1", "Device:D_TVS", "SMF24CA", "EBUS_A", "EBUS_B")])
# Bridge of two BAV99 (series pairs, SOT-23: 1 anode, 2 cathode, 3 middle).
# While Q5 pulls the bus LOW, one diode in each carries the whole bus current
# plus the 9 mA supply: up to about 110 mA, 100 mW per package (BAV99: 215 mA,
# 250 mW). EBUS+ is one diode drop below the terminals.
part("D2", "Diode:BAV99", "BAV99", 80, 35, {1: "GND_ISO", 2: "EBUS+", 3: "EBUS_A"})
part("D3", "Diode:BAV99", "BAV99", 80, 55, {1: "GND_ISO", 2: "EBUS+", 3: "EBUS_B"})
text(17, 26, "D2, D3: bridge rectifier, any polarity")
text(17, 80, DECOUPLING_NOTE, size=1.0)
text(17, 90, "Bus side: draws a constant 9 mA from the bus, also without USB power")

# --- B: receiver --------------------------------------------------------------
box(110, 15, 220, 95, "B  eBUS RX: thresholds 11.8 / 12.8 V at EBUS+")
# U4A: comparator with hysteresis, RX_CMP high = bus HIGH (reference: 2.5 V of U8).
# U4B: lights the LED of U7 while the bus is LOW (RX_CMP below RX_REF).
stack(135, 30, [
    ("R19", R, "200k", "EBUS+", "RX_DIV"),
    ("R20", R, "51k", "RX_DIV", "GND_ISO"),
    ("C10", C, "100p", "RX_DIV", "GND_ISO"),
    ("R21", R, "1M", "RX_CMP", "RX_DIV"),
    ("R47", R, "22k", "+5V_ISO", "RX_CMP"),
    ("R22", R, "1k2", "+5V_ISO", "RXLED_A"),
])
part("U4", CMP, "LM393", 175, 35, {3: "RX_DIV", 2: "RX_REF", 1: "RX_CMP"})
part("U4", CMP, "LM393", 175, 60, {5: "RX_CMP", 6: "RX_REF", 7: "RXLED_K"}, unit=2)
part("U4", CMP, "LM393", 214, 76, {8: "+5V_ISO", 4: "GND_ISO"}, unit=3)
decouple("C12", "100n", "+5V_ISO", "GND_ISO", 203, 76, ("U4", 8))

# --- C: transmitter -----------------------------------------------------------
box(225, 15, 300, 95, "C  eBUS TX: pulls the bus to about 9.5 V")
stack(250, 30, [
    # D7 sinks the whole bus supply current while Q5 is on: up to 100 mA (spec
    # 10.6), 0.75 W; fine for byte-long pulses, not continuously (C25/D4).
    ("D7", DZ, "7V5 1W (MM1W7V5)", "EBUS+", "TX_Z"),
    # Time limit: C25 couples the drive into the gate (tau = C25 x (R24 + R25),
    # 47 ms), D4 resets C25 whenever the drive is low (through R43, 0.1 ms, well within
    # one stop bit). Simulated (ngspice, 100 mA bus, BSS138 threshold 0.5-2.0 V,
    # up to 6 ohm): 40 back-to-back 0x00 bytes keep the bus below 10.8 V; a
    # drive stuck high releases the bus after 10-70 ms and turns Q5 fully off
    # after 35-110 ms, passing the linear region with up to 1.4 W, 12-19 mJ.
    ("C25", C, "47n", "TX_ISO", "TX_AC"),
    ("D4", "Device:D", "1N4148WS", "TX_AC", "GND_ISO"),
    ("R24", R, "1k", "TX_AC", "TX_GATE"),
    ("R25", R, "1M", "TX_GATE", "GND_ISO"),
])
part("Q5", NFET, "BSS138", 268, 80, {1: "TX_GATE", 3: "TX_Z", 2: "GND_ISO"})

# --- D: isolation ----------------------------------------------------------------
box(305, 15, 405, 95, "D  Isolation (optocouplers)")
# LTV-217: pins 1 anode, 2 cathode, 3 emitter, 4 collector.
# U6, TX: the LED hangs from +3V3 (R40) into EBUS_TX, so EBUS_TX low lights it
# (3.6 mA): UART polarity, no inversion; idle (high) keeps it dark. EBUS_TX is
# IO8, a strapping pin pulled up by R27: through reset, boot and flashing the
# LED stays dark and the transmitter off. The phototransistor, an emitter
# follower from +5V_ISO into R43 (2 mA), turns Q5 on.
part("U6", "Isolator:FODM217A", "LTV-217-B", 345, 35,
     {1: "TXLED_A", 2: "EBUS_TX", 4: "+5V_ISO", 3: "TX_ISO"},
     fields={"ref": (351, 27), "value": (351, 29.5)})
# U7, RX: LED lit while the bus is LOW (2.9 mA through R22), pulling EBUS_RX
# low against R42 (1.5 mA): EBUS_RX high = bus HIGH.
part("U7", "Isolator:FODM217A", "LTV-217-B", 345, 65,
     {1: "RXLED_A", 2: "RXLED_K", 4: "EBUS_RX", 3: "GND"},
     fields={"ref": (351, 57), "value": (351, 59.5)})
stack(388, 30, [
    ("R40", R, "560R", "+3V3", "TXLED_A"),
    ("R43", R, "2k2", "TX_ISO", "GND_ISO"),
    ("R42", R, "2k2", "+3V3", "EBUS_RX"),
])
decouple("C24", "100n", "+3V3", "GND", 390, 66, ("R42", 1))
text(307, 92, "Functional isolation (grounds apart, no creepage needed): no copper under U6/U7")

# --- J: bus-side 5 V supply ---------------------------------------------------------
box(305, 100, 405, 195, f"J  Bus-side 5 V supply: 9 mA from {CS_IN}")
# Constant-current source (0.6 V / (R1 + R48), about 9 mA) into the 5.0 V shunt regulator U8:
# the bus sees the same current at HIGH and LOW, whatever the bus side consumes.
part("Q1", PNP, "MMBT5401", 325, 122, {1: "CS_E", 2: CS_IN, 3: "CS_B"})
part("Q2", PNP, "MMBT5401", 378, 122, {1: "CS_B", 2: "CS_E", 3: "+5V_ISO"})
part("U8", REF431, "CJ431", 352, 142, {2: "+5V_ISO", 1: "RX_REF", 3: "GND_ISO"},
     fields={"ref": (358, 147), "value": (358, 149.5)})
stack(332, 160, [
    ("R1", R, "33R", CS_IN, "CS_R"),
    # R2 carries Q2's base current: 22k keeps 9 mA flowing at bus LOW (EBUS+ 8 V)
    # down to the MMBT5401's minimum hFE of 60; 100k delivered only 4-7 mA there
    # (sim/supplysim.py). Its own current passes R1 + R48, so the bus still sees
    # one regulated current: 9.1-10.6 mA from 8 to 24 V.
    ("R2", R, "22k", "CS_B", "GND_ISO"),
    ("R7", R, "10k", "+5V_ISO", "RX_REF"),
    ("R8", R, "10k", "RX_REF", "GND_ISO"),
])
# the bus side's 5 V rail: bulk and decoupling at the shunt regulator
decouple("C21", "10u", "+5V_ISO", "GND_ISO", 370, 144, ("U8", 2))
decouple("C23", "100n", "+5V_ISO", "GND_ISO", 386, 144, ("U8", 2))
stack(380, 165, [
    ("R48", R, "33R", "CS_R", "CS_E"),  # R1 + R48: two basic 33R instead of a 68R
])
part("#FLG04", "power:PWR_FLAG", "PWR_FLAG", 398, 165, {1: "+5V_ISO"})
# --- I: variant "dcdc": bus side powered from USB (not on the HAT) ---------------
if HAT:  # the current source runs from EBUS+ directly
    part("#FLG06", "power:PWR_FLAG", "PWR_FLAG", 390, 180, {1: "GND_ISO"})  # PS1 drives it on basic
else:
    text(307, 192, "CS_IN: EBUS+ (R3, default) or +12V_ISO (R4, variant dcdc), block I")
    box(302, 200, 405, 250, "I  Variant dcdc: bus side from USB (PS1)")
    # B0512S: unregulated, wants 10 % load: the current source draws 9 mA (108 mW).
    # R4 replaces R3 as the supply link of CS_IN; 12 V leaves the current source
    # enough headroom above the 5 V shunt regulator. Q1's emitter must move with
    # R1: on EBUS+ it would be forward-biased against CS_E and feed it from the bus.
    part("PS1", "Converter_DCDC_Isolated:MEE1S0512SC", "B0512S-1WR3", 335, 222,
         {1: "GND", 2: "VBUS", 3: "GND_ISO", 4: "+12V_ISO"})
    stack(385, 210, [
        ("R3", R, "0R", "EBUS+", "CS_IN"),
        ("R4", R, "0R", "+12V_ISO", "CS_IN"),
    ])
    decouple("C20", "10u", "VBUS", "GND", 322, 238, ("PS1", 2))
    decouple("C22", "10u", "+12V_ISO", "GND_ISO", 350, 238, ("PS1", 4))
    text(366, 240, "R3: default only;\nPS1, C20, C22, R4:\nvariant dcdc only")
    variant("dcdc", fit=["PS1", "C20", "C22", "R4"], omit=["R3"])

# --- E: USB -------------------------------------------------------------------
box(15, 100, 160, 195, "E  USB-C: power, flashing, console")
USB_VBUS = "USB_VBUS" if HAT else "VBUS"
part("J2", "Connector:USB_C_Receptacle_USB2.0_16P", "USB-C", 45, 145, {
    "A4": USB_VBUS, "A9": USB_VBUS, "B4": USB_VBUS, "B9": USB_VBUS,
    "A1": "GND", "A12": "GND", "B1": "GND", "B12": "GND", "SH": "GND",
    "A5": "CC1", "B5": "CC2",
    "A6": "USB_DP", "B6": "USB_DP", "A7": "USB_DM", "B7": "USB_DM",
})
stack(110, 115, [
    ("R17", R, "5k1", "CC1", "GND"),
    ("R18", R, "5k1", "CC2", "GND"),
])
part("U9", "Power_Protection:SRV05-4", "SRV05-4", 122, 152,
     {1: "USB_DP", 3: "USB_DM", 5: USB_VBUS, 2: "GND"},
     fields={"ref": (125, 138), "value": (125, 140.5)})
part("#FLG01", "power:PWR_FLAG", "PWR_FLAG", 95, 178, {1: "GND"})
part("#FLG02", "power:PWR_FLAG", "PWR_FLAG", 110, 178, {1: USB_VBUS})

# --- F: 3.3 V ------------------------------------------------------------------
box(165, 100, 235, 195, "F  3.3 V regulator")
part("U3", "Regulator_Linear:AMS1117-3.3", "AMS1117-3.3", 200, 125, {3: "VBUS", 1: "GND", 2: "+3V3"})
decouple("C7", "10u", "VBUS", "GND", 186, 142, ("U3", 3))
decouple("C8", "22u", "+3V3", "GND", 214, 142, ("U3", 2))

# --- G: ESP32-C3 --------------------------------------------------------------
box(15, 200, 225 if HAT else 235, 285, "G  ESP32-C3-WROOM-02")  # HAT: block K is wider
decouple("C14", "10u", "+3V3", "GND", 128, 222, ("U5", 1))
decouple("C15", "100n", "+3V3", "GND", 140, 222, ("U5", 1))
# HAT: the SPI flash U11 (DNP) on module pins 15, 6, 4, 3 (GP-SPI2 through the
# GPIO matrix), no test pads; the spare IOs are on TP7-TP12 (HAT: TP7, TP8)
FLASH = {"IO3": "FLASH_CS", "IO7": "FLASH_DO", "IO5": "FLASH_CLK", "IO4": "FLASH_DI"} if HAT else {}
SPARE_IO = ["IO0", "IO1"] if HAT else ["IO0", "IO1", "IO3", "IO5", "IO7", "IO10"]
esp_wroom("U5", 160, 245, {
    "3V3": "+3V3", "EN": "ESP_EN",
    "IO2": "+3V3" if HAT else "IO2",  # strapping, must be high at reset: pull-up (HAT: tied to 3V3)
    LED_IO: "LED_RED", "IO6": "EBUS_RX",  # basic: module pins 3, 5 (HAT: LED on pin 10)
    "IO8": "EBUS_TX",       # module pin 7; strapping, pull-up R27 (high at reset)
    "IO9": "BOOT",          # button, strapping
    "IO18": "USB_DM", "IO19": "USB_DP",
    "RXD0": "UART0_RX", "TXD0": "UART0_TX",
    **FLASH,
    **{io: io for io in SPARE_IO},  # brought out to test pads (block H)
})
stack(60, 215, [
    # HAT: weak enough for the Pi's GPIO17 pull-down to hold EN low (ESP32 off
    # until the Pi enables it); alone on USB it still starts, after about 50 ms
    ("R29", R, "470k" if HAT else "10k", "+3V3", "ESP_EN"),
    ("C13", C, "100n" if HAT else "1u", "ESP_EN", "GND"),
    *([("SW1", "Switch:SW_Push", "RESET", "ESP_EN", "GND")] if HAT else []),  # HAT: as plus-rpi0
    *([] if HAT else [("R28", R, "10k", "+3V3", "BOOT")]),  # HAT: IO9's internal and the Pi's pull-up
    ("SW2", "Switch:SW_Push", "BOOT", "BOOT", "GND"),
    *([] if HAT else [("R26", R, "10k", "+3V3", "IO2")]),
    ("R27", R, "10k", "+3V3", "EBUS_TX"),  # IO8 strapping pull-up
])
stack(200, 215, [
    ("R33", R, "1k", "LED_RED", "LED_R_A"),
    ("D9", LED, "red (TX)", "GND", "LED_R_A"),
])

# --- H: debug pads ------------------------------------------------------------
box(240, 100, 300, 195, "H  Test pads, screw holes")
# value = silkscreen label on the board (back side); spare IOs are labelled by their name
TP_LABEL = {"GND": "GND", "UART0_TX": "TX", "UART0_RX": "RX", "+3V3": "3V3",
            "+5V_ISO": "5V_ISO", "GND_ISO": "GND_ISO"}
TP_NETS = ["GND", "UART0_TX", "UART0_RX", "+3V3", "+5V_ISO", "GND_ISO", *SPARE_IO]
for i, net in enumerate(TP_NETS):
    part(f"TP{i + 1}", "Connector:TestPoint", TP_LABEL.get(net, net),
         248 + 13 * (i % 4), 112 + 18 * (i // 4), {1: net}, key="test pad 1.5 mm")
HOLE = "M2.5" if HAT else "M3"  # basic-rpi0: the Pi Zero's holes
for i in range(4):  # screw holes, no copper (the corners are on both sides of the barrier)
    part(f"H{i + 1}", "Mechanical:MountingHole", HOLE, 250 + 14 * i, 172, {})
text(242, 183, "IO6: eBUS RX, IO8: eBUS TX (UART polarity)\n"
     f"{LED_IO}: red LED (active high)\n"
     + ("SPI flash (DNP): IO3 CS, IO7 DO, IO5 CLK,\nIO4 DI; IO0, IO1: free, on TP7, TP8" if HAT
        else f"{', '.join(SPARE_IO)}: free, on TP7-TP12"))

if not HAT:
    write(Path(__file__).parent, "openebus adapter, USB powered, isolated (sketch, untested)",
          "ESP32-C3-WROOM-02, USB powered, eBUS side galvanically isolated")
