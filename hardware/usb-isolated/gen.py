#!/usr/bin/env python3
"""USB-powered adapter, isolated from the bus by optocouplers. Run: python3 gen.py"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from jlcparts import PARTS  # noqa: E402
from schgen import (CMP, DZ, LED, NFET, PNP, REF431, C, R,  # noqa: E402
                    box, esp_mini, init, part, stack, text, write)

init("openebus-adapter-usb", PARTS)

# ---------------------------------------------------------------- the circuit
# Two sides, joined only by the optocouplers U6 (TX) and U7 (RX):
#   logic side: VBUS (USB 5 V), +3V3, GND
#   bus side:   EBUS_A/EBUS_B terminals, EBUS+ rectified bus (about 1 V below
#               the terminals), +5V_ISO (fed from the bus), GND_ISO (= rectifier minus)
# With the logic side unpowered the LED of U6 is dark and the transmitter is off.

# --- A: bus input ------------------------------------------------------------
box(15, 15, 105, 95, "A  eBUS input: protection, rectifier")
part("J1", "Connector:Screw_Terminal_01x02", "eBUS", 45, 40, {1: "EBUS_A", 2: "EBUS_B"})
stack(45, 60, [("D1", "Diode:SMAJ24CA", "SMAJ24CA", "EBUS_A", "EBUS_B")])
part("D2", "Device:D_Bridge_+-AA", "MB10S", 80, 50,
     {1: "EBUS+", 2: "GND_ISO", 3: "EBUS_A", 4: "EBUS_B"},
     fields={"ref": (84, 36), "value": (84, 38.5)})
text(17, 26, "D2: silicon bridge, any polarity; drops about 1 V (low leakage)")
part("#FLG03", "power:PWR_FLAG", "PWR_FLAG", 95, 84, {1: "GND_ISO"})
text(17, 90, "Bus side: draws a constant 9 mA from the bus, also without USB power")

# --- B: receiver --------------------------------------------------------------
box(110, 15, 220, 95, "B  eBUS RX: thresholds 11.2 / 12.2 V at EBUS+")
# U4A: comparator with hysteresis, RX_CMP high = bus HIGH (reference: 2.5 V of U8).
# U4B: lights the LED of U7 while the bus is HIGH.
stack(135, 30, [
    ("R19", R, "1M", "EBUS+", "RX_DIV"),
    ("R20", R, "270k", "RX_DIV", "GND_ISO"),
    ("C10", C, "47p", "RX_DIV", "GND_ISO"),
    ("R21", R, "5M1", "RX_CMP", "RX_DIV"),
    ("R47", R, "22k", "+5V_ISO", "RX_CMP"),
    ("R22", R, "1k2", "+5V_ISO", "RXLED_A"),
    ("C12", C, "100n", "+5V_ISO", "GND_ISO"),
])
part("U4", CMP, "LM393", 185, 35, {3: "RX_DIV", 2: "RX_REF", 1: "RX_CMP"})
part("U4", CMP, "LM393", 185, 60, {5: "RX_REF", 6: "RX_CMP", 7: "RXLED_K"}, unit=2)
part("U4", CMP, "LM393", 205, 74, {8: "+5V_ISO", 4: "GND_ISO"}, unit=3)

# --- C: transmitter -----------------------------------------------------------
box(225, 15, 300, 95, "C  eBUS TX: pulls the bus to about 9.5 V")
stack(250, 30, [
    ("D7", DZ, "7V5 1W (1SMA4737A)", "EBUS+", "TX_Z"),
    ("R24", R, "1k", "TX_ISO", "TX_GATE"),
    ("R25", R, "100k", "TX_GATE", "GND_ISO"),
])
part("Q5", NFET, "BSS138", 262, 70, {1: "TX_GATE", 3: "TX_Z", 2: "GND_ISO"})

# --- D: isolation, bus-side supply ---------------------------------------------
box(305, 15, 405, 195, "D  Isolation (optocouplers), bus-side 5 V supply")
# TLP2355: LED on = output high; pins 1 anode, 3 cathode, 4 GND, 5 output, 6 supply.
# U6, TX: EBUS_TX high lights the LED, the output turns Q5 on.
part("U6", "Isolator:TLP2310", "TLP2355", 355, 46,
     {1: "TXLED_A", 3: "GND", 6: "+5V_ISO", 5: "TX_ISO", 4: "GND_ISO"},
     fields={"ref": (361, 36), "value": (361, 38.5)})
# U7, RX: LED lit while the bus is HIGH, EBUS_RX high = bus HIGH.
part("U7", "Isolator:TLP2310", "TLP2355", 355, 88,
     {1: "RXLED_A", 3: "RXLED_K", 6: "+3V3", 5: "EBUS_RX", 4: "GND"},
     fields={"ref": (361, 78), "value": (361, 80.5)})
# Constant-current source (0.6 V / R1, about 9 mA) into the 5.0 V shunt regulator U8:
# the bus sees the same current at HIGH and LOW, whatever the bus side consumes.
part("Q1", PNP, "MMBT5401", 325, 118, {1: "CS_E", 2: "EBUS+", 3: "CS_B"})
part("Q2", PNP, "MMBT5401", 378, 118, {1: "CS_B", 2: "CS_E", 3: "+5V_ISO"})
part("U8", REF431, "CJ431", 352, 138, {2: "+5V_ISO", 1: "RX_REF", 3: "GND_ISO"},
     fields={"ref": (358, 143), "value": (358, 145.5)})
stack(332, 155, [
    ("R1", R, "68R", "EBUS+", "CS_E"),
    ("R2", R, "100k", "CS_B", "GND_ISO"),
    ("R7", R, "10k", "+5V_ISO", "RX_REF"),
    ("R8", R, "10k", "RX_REF", "GND_ISO"),
    ("C21", C, "10u", "+5V_ISO", "GND_ISO"),
])
stack(380, 155, [
    ("C23", C, "100n", "+5V_ISO", "GND_ISO"),
    ("C24", C, "100n", "+3V3", "GND"),
    ("R40", R, "560R", "EBUS_TX", "TXLED_A"),
    ("R41", R, "100k", "EBUS_TX", "GND"),
])
part("#FLG04", "power:PWR_FLAG", "PWR_FLAG", 396, 138, {1: "+5V_ISO"})
text(307, 192, "Keep 5 mm creepage under U6/U7; no copper under the barrier")

# --- E: USB -------------------------------------------------------------------
box(15, 100, 160, 195, "E  USB-C: power, flashing, console")
part("J2", "Connector:USB_C_Receptacle_USB2.0_16P", "USB-C", 45, 145, {
    "A4": "VBUS", "A9": "VBUS", "B4": "VBUS", "B9": "VBUS",
    "A1": "GND", "A12": "GND", "B1": "GND", "B12": "GND", "S1": "GND",
    "A5": "CC1", "B5": "CC2",
    "A6": "USB_DP", "B6": "USB_DP", "A7": "USB_DM", "B7": "USB_DM",
})
stack(110, 115, [
    ("R17", R, "5k1", "CC1", "GND"),
    ("R18", R, "5k1", "CC2", "GND"),
])
part("U9", "Power_Protection:SRV05-4", "SRV05-4", 122, 152,
     {1: "USB_DP", 3: "USB_DM", 5: "VBUS", 2: "GND"},
     fields={"ref": (125, 138), "value": (125, 140.5)})
part("#FLG01", "power:PWR_FLAG", "PWR_FLAG", 95, 178, {1: "GND"})
part("#FLG02", "power:PWR_FLAG", "PWR_FLAG", 110, 178, {1: "VBUS"})

# --- F: 3.3 V ------------------------------------------------------------------
box(165, 100, 300, 195, "F  3.3 V regulator")
part("U3", "Regulator_Linear:AMS1117-3.3", "AMS1117-3.3", 215, 125, {3: "VBUS", 1: "GND", 2: "+3V3"})
stack(215, 155, [
    ("C7", C, "10u", "VBUS", "GND"),
    ("C8", C, "22u", "+3V3", "GND"),
    ("C14", C, "10u", "+3V3", "GND"),
    ("C15", C, "100n", "+3V3", "GND"),
])

# --- G: ESP32-C3 --------------------------------------------------------------
box(15, 200, 297, 285, "G  ESP32-C3-MINI-1")
esp_mini("U5", 160, 245, {
    "3V3": "+3V3", "EN": "ESP_EN",
    "IO2": "IO2",           # strapping, pull-up
    "IO4": "LED_GREEN", "IO5": "LED_RED",
    "IO7": "EBUS_RX",
    "IO8": "IO8",           # strapping, pull-up; status LED (active low)
    "IO9": "BOOT",          # button, strapping
    "IO10": "EBUS_TX",
    "IO18": "USB_DM", "IO19": "USB_DP",
    "RXD0": "UART0_RX", "TXD0": "UART0_TX",
})
stack(60, 215, [
    ("R29", R, "10k", "+3V3", "ESP_EN"),
    ("C13", C, "1u", "ESP_EN", "GND"),
    ("SW1", "Switch:SW_Push", "RESET", "ESP_EN", "GND"),
    ("R28", R, "10k", "+3V3", "BOOT"),
    ("SW2", "Switch:SW_Push", "BOOT", "BOOT", "GND"),
    ("R26", R, "10k", "+3V3", "IO2"),
    ("R27", R, "10k", "+3V3", "IO8"),
])
stack(250, 215, [
    ("R32", R, "1k", "LED_GREEN", "LED_G_A"),
    ("D8", LED, "green (RX)", "GND", "LED_G_A"),
    ("R33", R, "1k", "LED_RED", "LED_R_A"),
    ("D9", LED, "red (TX)", "GND", "LED_R_A"),
    ("R34", R, "1k", "+3V3", "LED_B_A"),
    ("D10", LED, "yellow (status)", "IO8", "LED_B_A"),
])

# --- H: debug header ----------------------------------------------------------
box(302, 200, 405, 250, "H  Debug header, pin notes")
part("J3", "Connector_Generic:Conn_01x04", "UART0 debug", 335, 218,
     {1: "GND", 2: "UART0_TX", 3: "UART0_RX", 4: "+3V3"})
text(345, 246, "IO7: eBUS RX, IO10: eBUS TX (inverted)\nIO0, IO1, IO3, IO6: free\nLEDs: green/red active high, yellow active low")

write(Path(__file__).parent, "openebus adapter, USB powered, isolated (sketch, untested)",
      "ESP32-C3-MINI-1, USB powered, eBUS side galvanically isolated")
