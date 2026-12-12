#!/usr/bin/env python3
"""USB-powered adapter, bus side isolated and powered from USB through the
isolator's integrated DC/DC converter: it takes no supply current from the bus.
Run: python3 gen.py"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from jlcparts import PARTS_PLUS  # noqa: E402
from schgen import (DECOUPLING_NOTE, decouple, CMP, DZ, LED, NFET, REF431, C, R,  # noqa: E402
                    box, custom_symbol, init, part, stack, text, write)

# plus-rpi0/gen.py imports this circuit under its own name: as a Pi HAT, USB's
# VBUS is on its own net (USB_VBUS) behind a P-FET, no pull-up R28 on BOOT (IO9's
# internal one and the Pi's GPIO4), IO8 tied to +3V3 instead of the pull-up R27,
# R29/C13 470k/100n on EN, the LEDs moved left (blocks K, L beside G and below D).
HAT = __name__ != "__main__"
if not HAT:
    init("openebus-adapter-plus", PARTS_PLUS)

# ---------------------------------------------------------------- the circuit
# Two sides, joined only by U6 (CA-IS2631HA: digital isolator with an
# integrated, regulated isolated DC/DC converter):
#   logic side: VBUS (USB 5 V), +3V3, GND
#   bus side:   EBUS_A/EBUS_B terminals, EBUS+ rectified bus (about 1 V below
#               the terminals), +5V_ISO (from U6), GND_ISO (= rectifier minus)
# The bus only feeds the receiver's divider (at most 0.1 mA at 24 V). Without
# USB power the whole bus side is off and the transmitter's gate is held low.

# --- A: bus input ------------------------------------------------------------
box(15, 15, 105, 95, "A  eBUS input: protection, rectifier")
part("J1", "Connector:Screw_Terminal_01x02", "eBUS", 45, 40, {1: "EBUS_A", 2: "EBUS_B"})
stack(45, 60, [("D1", "Device:D_TVS", "SMF24CA", "EBUS_A", "EBUS_B")])
# Bridge of two BAV99 (series pairs, SOT-23: 1 anode, 2 cathode, 3 middle).
# While Q5 pulls the bus LOW, one diode in each carries the whole bus current:
# up to 100 mA, about 90 mW per package (BAV99: 215 mA, 250 mW). The receiver
# sees EBUS+ one diode drop below the terminals, as with a bridge rectifier.
part("D2", "Diode:BAV99", "BAV99", 80, 35, {1: "GND_ISO", 2: "EBUS+", 3: "EBUS_A"})
part("D3", "Diode:BAV99", "BAV99", 80, 55, {1: "GND_ISO", 2: "EBUS+", 3: "EBUS_B"})
text(17, 26, "D2, D3: bridge rectifier, any polarity")
text(17, 90, "No supply current from the bus: only the divider R19/R20")

# --- B: receiver --------------------------------------------------------------
box(110, 15, 220, 95, "B  eBUS RX: thresholds 12.2 / 12.8 V at EBUS+")
# U4A: comparator with hysteresis, RX_CMP high = bus HIGH. Reference: 2.5 V of U8.
# Falling 12.16 V, rising 12.80 V at EBUS+ (about 13.1 / 13.7 V at the terminals),
# with R47 pulling the open-collector output to +5V_ISO (the isolator's input).
stack(135, 30, [
    ("R19", R, "200k", "EBUS+", "RX_DIV"),
    ("R20", R, "51k", "RX_DIV", "GND_ISO"),
    ("C10", C, "47p", "RX_DIV", "GND_ISO"),
    ("R21", R, "1M", "RX_CMP", "RX_DIV"),
    ("R47", R, "22k", "+5V_ISO", "RX_CMP"),
    ("R7", R, "1k", "+5V_ISO", "RX_REF"),
])
part("U4", CMP, "LM393", 185, 35, {3: "RX_DIV", 2: "RX_REF", 1: "RX_CMP"})
part("U4", CMP, "LM393", 185, 60, {5: "GND_ISO", 6: "RX_REF"}, unit=2)  # unused: output low
part("U4", CMP, "LM393", 214, 76, {8: "+5V_ISO", 4: "GND_ISO"}, unit=3)
decouple("C12", "100n", "+5V_ISO", "GND_ISO", 203, 76, ("U4", 8))
part("U8", REF431, "CJ431", 165, 84, {2: "RX_REF", 1: "RX_REF", 3: "GND_ISO"},
     fields={"ref": (171, 89), "value": (171, 91.5)})

# --- C: transmitter -----------------------------------------------------------
box(225, 15, 300, 95, "C  eBUS TX: pulls the bus to about 9.5 V")
stack(250, 30, [
    # D7 sinks the whole bus supply current while Q5 is on: up to 100 mA (spec
    # 10.6), 0.75 W; fine for byte-long pulses, not continuously (C25/D4).
    ("D7", DZ, "7V5 1W (MM1W7V5)", "EBUS+", "TX_Z"),
    # Time limit: C25 couples the drive into the gate (tau = C25 x (R24 + R25),
    # 47 ms), D4 resets C25 whenever the drive is low (through U6's output,
    # microseconds, well within one stop bit). U6 drives with 4.67-5.43 V. Simulated (ngspice, 100 mA bus, BSS138 threshold 0.5-2.0 V,
    # up to 6 ohm): 40 back-to-back 0x00 bytes keep the bus below 10.8 V; a
    # drive stuck high releases the bus after 10-70 ms and turns Q5 fully off
    # after 35-110 ms, passing the linear region with up to 1.4 W, 12-19 mJ.
    ("C25", C, "47n", "TX_ISO", "TX_AC"),
    ("D4", "Device:D", "1N4148WS", "TX_AC", "GND_ISO"),
    ("R24", R, "1k", "TX_AC", "TX_GATE"),
    ("R25", R, "1M", "TX_GATE", "GND_ISO"),
])
part("Q5", NFET, "BSS138", 268, 80, {1: "TX_GATE", 3: "TX_Z", 2: "GND_ISO"})
text(227, 92, "Q5 gate driven with 5 V by U6 (VO2)")

# --- D: isolation and isolated supply ---------------------------------------------
box(305, 15, 405, 148 if HAT else 195, "D  Isolation and isolated 5 V supply (U6)")
# CA-IS2631HA (datasheet v1.00): channels 2, 3 A->B, channel 1 B->A. If an
# input is lost (input side unpowered), VO1/VO3 go high, VO2 low. VDDP (3-5.5 V)
# feeds the converter: 5 V in, SEL tied to VISOIN -> VISOOUT regulated
# 4.67-5.43 V, at least 80 mA (the bus side needs about 4 mA); no minimum
# load. VDDL sets the logic side's levels (+3V3 for the ESP). VISOIN, the bus
# side's own supply, joins VISOOUT on the board. 2.5 kVrms; 3.45 mm creepage.
# TX: EBUS_TX -> VI2 -> VO2 (default low: transmitter off) drives C25 directly.
# RX: RX_CMP -> VI1 -> VO1 -> EBUS_RX (default high = bus HIGH).
IS2631 = "openebus:CA-IS2631HA"
custom_symbol(IS2631,
              [("VDDP", [6]), ("VDDL", [7]), ("VI2", [3]), ("VI3", [4]), ("VO1", [1]),
               ("EN1", [2]), ("GNDA", [5, 8])],
              [("VISOOUT", [11]), ("VISOIN", [10]), ("SEL", [16]), ("VO2", [15]),
               ("VO3", [14]), ("VI1", [13]), ("GNDB", [9, 12])])
part("U6", IS2631, "CA-IS2631HA", 355, 72,
     {6: "VBUS", 7: "+3V3", 3: "EBUS_TX", 4: "GND", 1: "EBUS_RX", 2: "GND", 5: "GND", 8: "GND",
      11: "+5V_ISO", 10: "+5V_ISO", 16: "+5V_ISO", 15: "TX_ISO", 13: "RX_CMP", 9: "GND_ISO", 12: "GND_ISO"})
decouple("C20", "10u 25V", "VBUS", "GND", 318, 42, ("U6", 6))
decouple("C26", "100n", "VBUS", "GND", 332, 42, ("U6", 6))
decouple("C24", "1u", "+3V3", "GND", 318, 100, ("U6", 7))
decouple("C21", "10u 25V", "+5V_ISO", "GND_ISO", 376, 42, ("U6", 11))
decouple("C23", "100n", "+5V_ISO", "GND_ISO", 390, 42, ("U6", 11))
decouple("C22", "1u", "+5V_ISO", "GND_ISO", 390, 100, ("U6", 10))
stack(322, 125, [("R41", R, "100k", "EBUS_TX", "GND")])  # VI2 low while the ESP pin floats
# U6's pins are passive in the drawn symbol: the flags mark its output as the
# bus side's supply for the rule check.
part("#FLG03", "power:PWR_FLAG", "PWR_FLAG", 385, 125, {1: "+5V_ISO"})
part("#FLG04", "power:PWR_FLAG", "PWR_FLAG", 398, 125, {1: "GND_ISO"})
text(307, 139 if HAT else 180, "VI3: unused input, tied to GND; EN1 tied to GND (VO1 enabled).\n"
     "Functional isolation (grounds apart, no creepage needed): no copper under U6.")

# --- E: USB -------------------------------------------------------------------
box(15, 100, 160, 195, "E  USB-C: power, flashing, console")
USB_VBUS = "USB_VBUS" if HAT else "VBUS"  # HAT: behind the P-FET Q6 (block L)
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
box(165, 100, 300, 195, "F  3.3 V regulator (low dropout)")
text(167, 175, DECOUPLING_NOTE, size=1.0)
part("U3", "Regulator_Linear:TLV75533PDBV", "TLV75533P", 215, 125,
     {1: "VBUS", 3: "VBUS", 2: "GND", 5: "+3V3"})
decouple("C7", "10u 25V", "VBUS", "GND", 195, 140, ("U3", 1))
decouple("C8", "10u", "+3V3", "GND", 235, 140, ("U3", 5))
text(167, 192, "TLV75533P: 500 mA, 0.24 V dropout at 500 mA")

# --- G: ESP32-C6 --------------------------------------------------------------
box(15, 200, 225 if HAT else 297, 285, "G  ESP32-C6-MINI-1")
decouple("C14", "10u", "+3V3", "GND", 172, 211, ("U5", 3))
decouple("C15", "100n", "+3V3", "GND", 186, 211, ("U5", 3))
part("U5", "RF_Module:ESP32-C6-MINI-1", "ESP32-C6-MINI-1", 160, 245, {
    3: "+3V3", **{n: "GND" for n in (1, 2, 11, 14, *range(36, 54))},
    8: "ESP_EN",
    # eBUS: plus IO4/IO5 (LP UART pins; strapping, SDIO edge only); HAT IO2/IO3
    # (pads 5, 6; no strapping pins). All float at reset, R41 holds TX low.
    **({5: "EBUS_RX", 6: "EBUS_TX"} if HAT else {9: "EBUS_RX", 10: "EBUS_TX"}),
    22: "+3V3" if HAT else "IO8",  # strapping, must be high for download boot
    23: "BOOT",             # IO9: button, strapping
    17: "USB_DM", 18: "USB_DP",  # IO12, IO13
    30: "UART0_RX", 31: "UART0_TX",  # IO17, IO16
    # HAT: LEDs on IO6, IO7, IO14; the SPI flash U11 (DNP) on IO1 CS, IO0 DO,
    # IO5 CLK, IO4 DI (GP-SPI2 through the GPIO matrix)
    **({15: "LED_BUS", 16: "LED_NET", 19: "LED_ERR",
        13: "FLASH_CS", 12: "FLASH_DO", 10: "FLASH_CLK", 9: "FLASH_DI"} if HAT else
       {13: "LED_BUS", 15: "LED_NET", 16: "LED_ERR"}),  # IO1, IO6, IO7 (bottom, next to the LEDs)
})
stack(60, 213, [
    # HAT: weak enough for the Pi's GPIO17 pull-down to hold EN low (ESP32 off
    # until the Pi enables it); alone on USB it still starts, after about 50 ms
    ("R29", R, "470k" if HAT else "10k", "+3V3", "ESP_EN"),
    ("C13", C, "100n" if HAT else "1u", "ESP_EN", "GND"),
    ("SW1", "Switch:SW_Push", "RESET", "ESP_EN", "GND"),
    *([] if HAT else [("R28", R, "10k", "+3V3", "BOOT")]),  # HAT: IO9's internal and the Pi's pull-up
    ("SW2", "Switch:SW_Push", "BOOT", "BOOT", "GND"),
    *([] if HAT else [("R27", R, "10k", "+3V3", "IO8")]),  # HAT: IO8 tied to +3V3
])
stack(205 if HAT else 250, 213, [
    ("R32", R, "330R", "LED_BUS", "LED_G_A"),
    ("D8", LED, "green (bus)", "GND", "LED_G_A"),
    ("R34", R, "1k", "LED_NET", "LED_Y_A"),
    ("D10", LED, "yellow (network)", "GND", "LED_Y_A"),
    ("R33", R, "1k", "LED_ERR", "LED_R_A"),
    ("D9", LED, "red (error)", "GND", "LED_R_A"),
])

# --- H: debug pads ------------------------------------------------------------
box(302, 200, 405, 250, "H  Debug test pads, pin notes")
# HAT: TX/RX on the Pi's side of R49/R50 (PI_RXD carries the ESP32's TX), so a
# probe or USB-UART on the pads sees the same 1k as the Pi
UART_TP = ("PI_RXD", "PI_TXD") if HAT else ("UART0_TX", "UART0_RX")
TP_LABEL = {"GND": "GND", UART_TP[0]: "TX", UART_TP[1]: "RX", "+3V3": "3V3", "VBUS": "5V"}  # value = silkscreen label on the board
for i, net in enumerate(["GND", *UART_TP, "+3V3", "VBUS"]):
    part(f"TP{i + 1}", "Connector:TestPoint", TP_LABEL[net], 315 + 18 * i, 222, {1: net},
         key="test pad 1.5 mm")
if HAT:
    text(305, 240, "IO2: eBUS RX, IO3: eBUS TX (inverted); LEDs active high: IO6 bus,\n"
         "IO7 network, IO14 error. SPI flash (DNP): IO1 CS, IO0 DO, IO5 CLK, IO4 DI.\n"
         "Strapping: IO4, IO5, IO15 floating, IO8 tied to 3V3, IO9 BOOT. Free: IO15, IO18-23")
else:
    text(305, 240, "IO4: eBUS RX, IO5: eBUS TX (inverted; LP UART pins); LEDs active high:\n"
         "IO1 bus, IO6 network, IO7 error. Strapping: IO4, IO5 (SDIO edge only), IO15\n"
         "floating, IO8 pulled up, IO9 BOOT. Free: IO0, IO2, IO3, IO14, IO15, IO18-23")

if not HAT:
    write(Path(__file__).parent, "openebus adapter plus, USB powered, isolated (sketch, untested)",
          "ESP32-C6-MINI-1, eBUS side isolated and powered from USB (CA-IS2631HA)")
