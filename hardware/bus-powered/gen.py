#!/usr/bin/env python3
"""Bus- or USB-powered adapter (not isolated). Run: python3 gen.py"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from jlcparts import PARTS  # noqa: E402
from schgen import (CMP, DS, DZ, LED, NFET, NPN, PNP, REF431, C, CP, D, L, R,  # noqa: E402
                    box, custom_symbol, esp_mini, init, part, stack, text, write)

init("openebus-adapter-bus", PARTS)

# ---------------------------------------------------------------- the circuit
# Net names: EBUS_A/EBUS_B bus terminals; EBUS+ rectified bus (1 to 1.5 V below
# the terminals); GND = rectifier minus (NOT isolated from the bus); VSTORE
# supercap rail (clamped to 5.0 V); VIN buck input; VBUS USB 5 V; +3V3.

# --- A: bus input ------------------------------------------------------------
box(15, 15, 105, 95, "A  eBUS input: protection, rectifier")
part("J1", "Connector:Screw_Terminal_01x02", "eBUS", 45, 40, {1: "EBUS_A", 2: "EBUS_B"})
stack(45, 60, [("D1", "Diode:SMAJ24CA", "SMAJ24CA", "EBUS_A", "EBUS_B")])
part("D2", "Device:D_Bridge_+-AA", "MB10S", 80, 50,
     {1: "EBUS+", 2: "GND", 3: "EBUS_A", 4: "EBUS_B"},
     fields={"ref": (84, 36), "value": (84, 38.5)})
# rectified bus voltage / 11 for the ADC (the firmware samples the idle HIGH level)
stack(45, 68, [
    ("R37", R, "1M", "EBUS+", "EBUS_SENSE"),
    ("R38", R, "100k", "EBUS_SENSE", "GND"),
    ("C18", C, "1n", "EBUS_SENSE", "GND"),
])
part("#FLG01", "power:PWR_FLAG", "PWR_FLAG", 82, 84, {1: "GND"})
part("#FLG02", "power:PWR_FLAG", "PWR_FLAG", 95, 84, {1: "EBUS+"})
text(17, 26, "D2: silicon bridge, any polarity; drops 1 to 1.5 V (low leakage)")

# --- B: constant-current bus supply -----------------------------------------
box(110, 15, 285, 95, "B  Bus supply: constant current, about 16 mA + up to 30 mA set by PWM; off while USB is present")
stack(135, 30, [
    ("R1", R, "75R", "EBUS+", "CS_SRC"),
    ("R2", R, "2k2", "CS_SRC", "CS_SENSE"),
    ("R3", R, "1M", "CS_SRC", "CS_GATE"),
    ("D3", "Diode:BZT52Bxx", "BZT52C12", "CS_SRC", "CS_GATE"),
    ("C1", C, "1n", "CS_SRC", "CS_GATE"),
    ("R4", R, "220k", "CS_GATE", "CS_RG"),
    ("R5", R, "1M", "EBUS+", "BUS_EN"),
    ("R6", R, "1M", "BUS_EN", "GND"),
])
stack(197, 57, [("R46", R, "75R", "EBUS+", "CS_SRC")])  # R1 || R46 = 37.5 Ohm
text(112, 92, "C1: optional (loop compensation)")
# sense transistor: limits the voltage across R1 || R46 to one Vbe
part("Q2", PNP, "MMBT5401", 180, 40, {1: "CS_SENSE", 2: "EBUS+", 3: "CS_GATE"})
# pass transistor: drops (bus - VSTORE) at the set current, up to 0.8 W
# symbol of the ZXMP4A16G: same SOT-223 order as the DMP6185SE (1 G, 2 D, 3 S, tab D)
part("Q1", "Transistor_FET:ZXMP4A16G", "DMP6185SE (60V P-FET)", 215, 40,
     {1: "CS_GATE", 3: "CS_SRC", 2: "VSTORE"})
# enable: on when the bus is present and USB is not
part("Q3", NFET, "BSS138", 180, 75, {1: "BUS_EN", 3: "CS_RG", 2: "GND"})
part("Q4", NFET, "BSS138", 215, 75, {1: "VBUS_DET", 3: "BUS_EN", 2: "GND"})
# setpoint: Q6 sinks I = (CS_CTL - 0.65 V) / R35 from the sense node, which adds
# I * R2 to the voltage the loop keeps across R1. PWM 0 % (or reset): base current only.
part("Q6", NPN, "MMBT3904", 262, 40, {1: "CS_CTL", 3: "CS_SENSE", 2: "CS_RE"})
stack(258, 66, [
    ("R35", R, "4k7", "CS_RE", "GND"),
    ("R36", R, "22k", "CS_PWM", "CS_CTL"),
    ("C17", C, "4u7", "CS_CTL", "GND"),
    ("R39", R, "470k", "CS_CTL", "GND"),
])

# --- C: storage, clamp, power path ------------------------------------------
box(290, 15, 405, 95, "C  Storage (supercap), 5.0 V shunt clamp, power path")
stack(315, 30, [
    ("C2", CP, "0.47F 5.5V low-ESR", "VSTORE", "GND"),
    ("R7", R, "22k", "VSTORE", "TL_REF"),
    ("R8", R, "22k", "TL_REF", "GND"),
    ("D4", DS, "1N5819WS", "VIN", "VSTORE"),
    ("D5", D, "SM4007PL", "VIN", "VBUS"),  # silicon: no leakage back into VBUS_DET
    ("C4", C, "47u", "VIN", "GND"),
    ("R30", R, "1M", "VSTORE", "VSTORE_SENSE"),
    ("R31", R, "1M", "VSTORE_SENSE", "GND"),
])
# R42 takes part of the clamp's dissipation
part("U1", REF431, "CJ431", 375, 42, {2: "TL_K", 1: "TL_REF", 3: "GND"},
     fields={"ref": (360, 35), "value": (360, 37.5)})
stack(375, 58, [
    ("R42", R, "33R 0805", "VSTORE", "TL_K"),
    ("C16", C, "100n", "VSTORE_SENSE", "GND"),
    ("C5", C, "10u", "VIN", "GND"),
    ("C19", C, "47u", "VIN", "GND"),
])

# --- D: undervoltage lockout + buck -----------------------------------------
box(15, 100, 215, 195, "D  Start/stop switch (on 4.4 V, off 3.5 V at VIN) and 3.3 V buck")
# U2 conducts when UV_IN > 2.5 V and turns Q7 on; R11 adds the hysteresis.
stack(40, 115, [
    ("R9", R, "47k", "VIN", "UV_IN"),
    ("R10", R, "100k", "UV_IN", "GND"),
    ("R11", R, "150k", "PGOOD", "UV_IN"),
    ("C6", C, "100n", "VIN", "GND"),
    ("R12", R, "1M", "BUCK_EN", "GND"),
    ("R13", R, "68k", "VBUS", "VBUS_DET"),
    ("R14", R, "100k", "VBUS_DET", "GND"),
    ("L1", L, "2u2 2.8A", "SW", "+3V3"),
    ("R15", R, "150k", "+3V3", "FB"),
    ("R16", R, "33k", "FB", "GND"),
])
stack(72, 115, [
    ("R43", R, "22k", "UV_K", "UV_B"),
    ("R44", R, "100k", "VIN", "UV_B"),
    ("R45", R, "47k", "PGOOD", "GND"),
])
part("U2", REF431, "CJ431", 104, 125, {2: "UV_K", 1: "UV_IN", 3: "GND"},
     fields={"ref": (98, 133), "value": (98, 135.5)})
part("Q7", PNP, "MMBT3906", 135, 125, {1: "UV_B", 2: "VIN", 3: "PGOOD"})
# buck enable = start/stop switch OR USB present
part("D6", "Diode:BAT54C", "BAT54C", 175, 125, {1: "PGOOD", 2: "VBUS_DET", 3: "BUCK_EN"})
# SY8089AAAC: same pins as the TLV62568DBV (1 EN, 2 GND, 3 LX, 4 IN, 5 FB), 0.6 V reference
custom_symbol("openebus:SY8089AAAC", [("IN", [4]), ("EN", [1]), ("GND", [2])], [("LX", [3]), ("FB", [5])], 15.24)
part("U3", "openebus:SY8089AAAC", "SY8089AAAC", 110, 165,
     {4: "VIN", 1: "BUCK_EN", 2: "GND", 3: "SW", 5: "FB"})
stack(175, 160, [
    ("C7", C, "10u", "+3V3", "GND"),
    ("C8", C, "22u", "+3V3", "GND"),
])
part("#FLG03", "power:PWR_FLAG", "PWR_FLAG", 150, 188, {1: "VIN"})
part("#FLG04", "power:PWR_FLAG", "PWR_FLAG", 170, 188, {1: "+3V3"})

# --- E: receiver --------------------------------------------------------------
box(220, 100, 320, 195, "E  eBUS RX: thresholds 11.4 / 12.4 V at EBUS+")
stack(245, 115, [
    ("R19", R, "1M", "EBUS+", "RX_DIV"),
    ("R20", R, "100k", "RX_DIV", "GND"),
    ("C10", C, "47p", "RX_DIV", "GND"),
    ("R21", R, "3M", "EBUS_RX", "RX_DIV"),
    ("R22", R, "200k", "+3V3", "RX_REF"),
    ("R23", R, "100k", "RX_REF", "GND"),
    ("C11", C, "100n", "RX_REF", "GND"),
    ("C12", C, "100n", "+3V3", "GND"),
    ("R47", R, "10k", "+3V3", "EBUS_RX"),
])
part("U4", CMP, "LM393", 292, 122, {3: "RX_DIV", 2: "RX_REF", 1: "EBUS_RX"})
part("U4", CMP, "LM393", 292, 148, {5: "GND", 6: "GND"}, unit=2)  # spare
part("U4", CMP, "LM393", 292, 176, {8: "+3V3", 4: "GND"}, unit=3)

# --- F: transmitter -----------------------------------------------------------
box(325, 100, 405, 195, "F  eBUS TX: pulls the bus to about 9.5 V")
stack(350, 115, [
    ("D7", DZ, "7V5 1W (1SMA4737A)", "EBUS+", "TX_Z"),
    ("R24", R, "1k", "EBUS_TX", "TX_GATE"),
    ("R25", R, "100k", "TX_GATE", "GND"),
])
part("Q5", NFET, "BSS138", 365, 160, {1: "TX_GATE", 3: "TX_Z", 2: "GND"})
text(327, 190, "EBUS_TX high = bus LOW (invert the UART TX)")

# --- G: USB -------------------------------------------------------------------
box(15, 200, 120, 285, "G  USB-C: power, flashing, console")
part("J2", "Connector:USB_C_Receptacle_USB2.0_16P", "USB-C", 40, 242, {
    "A4": "VBUS", "A9": "VBUS", "B4": "VBUS", "B9": "VBUS",
    "A1": "GND", "A12": "GND", "B1": "GND", "B12": "GND", "S1": "GND",
    "A5": "CC1", "B5": "CC2",
    "A6": "USB_DP", "B6": "USB_DP", "A7": "USB_DM", "B7": "USB_DM",
})
part("U9", "Power_Protection:SRV05-4", "SRV05-4", 98, 228,
     {1: "USB_DP", 3: "USB_DM", 5: "VBUS", 2: "GND"},
     fields={"ref": (101, 214), "value": (101, 216.5)})
stack(98, 262, [
    ("R17", R, "5k1", "CC1", "GND"),
    ("R18", R, "5k1", "CC2", "GND"),
])
text(17, 282, "USB GND = board GND = bus rectifier minus: NOT isolated")

# --- H: ESP32-C3 --------------------------------------------------------------
box(125, 200, 297, 285, "H  ESP32-C3-MINI-1")
box(302, 200, 405, 250, "I  Debug header, pin notes")
esp_mini("U5", 215, 245, {
    "3V3": "+3V3", "EN": "ESP_EN",
    "IO0": "EBUS_SENSE",    # ADC1_CH0: rectified bus voltage / 11
    "IO1": "VBUS_DET",      # high while USB power is present
    "IO2": "IO2",           # strapping, pull-up
    "IO3": "VSTORE_SENSE",  # ADC1_CH3: VSTORE / 2
    "IO4": "LED_GREEN", "IO5": "LED_RED",
    "IO6": "CS_PWM",        # PWM, sets the bus current
    "IO7": "EBUS_RX",
    "IO8": "IO8",           # strapping, pull-up; status LED (active low)
    "IO9": "BOOT",          # button, strapping
    "IO10": "EBUS_TX",
    "IO18": "USB_DM", "IO19": "USB_DP",
    "RXD0": "UART0_RX", "TXD0": "UART0_TX",
})
stack(150, 215, [
    ("R29", R, "10k", "+3V3", "ESP_EN"),
    ("C13", C, "1u", "ESP_EN", "GND"),
    ("SW1", "Switch:SW_Push", "RESET", "ESP_EN", "GND"),
    ("R28", R, "10k", "+3V3", "BOOT"),
    ("SW2", "Switch:SW_Push", "BOOT", "BOOT", "GND"),
    ("R26", R, "10k", "+3V3", "IO2"),
    ("R27", R, "10k", "+3V3", "IO8"),
    ("C14", C, "10u", "+3V3", "GND"),
    ("C15", C, "100n", "+3V3", "GND"),
], pitch=7.62)
stack(268, 215, [
    ("R32", R, "1k", "LED_GREEN", "LED_G_A"),
    ("D8", LED, "green (RX)", "GND", "LED_G_A"),
    ("R33", R, "1k", "LED_RED", "LED_R_A"),
    ("D9", LED, "red (TX)", "GND", "LED_R_A"),
    ("R34", R, "1k", "+3V3", "LED_B_A"),
    ("D10", LED, "yellow (status)", "IO8", "LED_B_A"),
])
part("J3", "Connector_Generic:Conn_01x04", "UART0 debug", 335, 218,
     {1: "GND", 2: "UART0_TX", 3: "UART0_RX", 4: "+3V3"})
text(345, 246, "IO0: bus voltage / 11 (ADC)\nIO1: high = USB power present\nIO3: VSTORE / 2 (ADC)\nIO6: PWM, bus current setpoint\nIO7: eBUS RX, IO10: eBUS TX (inverted)\nLEDs: green/red active high, yellow active low")

write(Path(__file__).parent, "openebus adapter, bus or USB powered (sketch, untested)",
      "ESP32-C3-MINI-1, powered from USB or from the eBUS, not isolated")
