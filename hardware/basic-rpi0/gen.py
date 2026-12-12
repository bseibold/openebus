#!/usr/bin/env python3
"""basic as a Raspberry Pi Zero HAT (uHAT size, 65 x 30 mm). Run: python3 gen.py

The circuit is basic's (../basic/gen.py, imported), with differences that
gen.py switches on when imported: the Pi Zero's M2.5 screw holes, no variant
dcdc (no room for PS1) and so no supply link R3 (the current source runs from
EBUS+), IO2 tied to +3V3 instead of the pull-up R26, no pull-up R28 on BOOT,
R29/C13 470k/100n on EN, a RESET button SW1 on EN (as plus has), and USB's
VBUS on its own net, USB_VBUS. Plus block
K: the Pi's 40-pin header (2x20 socket), on the board's back. Powering from USB with the Pi attached
is not supported (the unpowered Pi's pins would pull EN and BOOT low).
  - UART: the Pi's UART (GPIO14 TXD, GPIO15 RXD) to the ESP32's UART0, so
    the Pi talks to the adapter firmware the way a USB host does, and can
    flash the module (esptool) through GPIO17 (EN) and GPIO4 (BOOT).
  - Power: the Pi's 5 V through a Schottky diode (D10) into VBUS; USB through
    a P-FET (Q6, drain at USB, source at VBUS). Its gate sits on PI_5V, pulled
    to GND by R53: without the Pi it is on and USB feeds VBUS without a drop;
    with the Pi it is off, and its body diode blocks VBUS from the USB port.
    Neither source feeds the other; from the Pi, VBUS is about 4.65 V, enough
    for the AMS1117 (needs about 4.4 V).
  - 1k in every signal line (R49-R52): limits the current when only one of
    Pi and ESP32 is powered, and when the BOOT button pulls against GPIO4 or
    the RESET button against GPIO17.
No ID EEPROM; the Pi's 3.3 V, I2C and the other GPIOs are unused.
"""

import importlib.util
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from jlcparts import PARTS  # noqa: E402
from schgen import C, DS, R, box, decouple, init, part, stack, text, write  # noqa: E402

init("openebus-adapter-basic-rpi0", PARTS, stable_ids=True)

# basic's circuit, blocks A-J
spec = importlib.util.spec_from_file_location("basic_circuit", HERE.parent / "basic" / "gen.py")
spec.loader.exec_module(importlib.util.module_from_spec(spec))

# --- in block G: SPI flash for data (definitions), not populated -----------------
# As on plus-rpi0, but on CS IO3, DO IO7, CLK IO5, DI IO4: 32 Mbit, standard SPI (GP-SPI2
# through the GPIO matrix); WP and HOLD tied high; R57 keeps it deselected while IO3 floats.
part("U11", "Memory_Flash:W25Q32JVSS", "P25D32SH", 95, 266, {
    1: "FLASH_CS", 2: "FLASH_DO", 3: "+3V3", 4: "GND", 5: "FLASH_DI", 6: "FLASH_CLK", 7: "+3V3", 8: "+3V3",
}, key="P25D32SH (DNP)")
decouple("C28", "100n", "+3V3", "GND", 65, 260, ("U11", 8), key="100n (DNP)")
stack(30, 260, [("R57", R, "10k", "+3V3", "FLASH_CS", "10k (DNP)")])
text(18, 278, "U11: SPI flash for data, DNP\nIO3 CS, IO7 DO, IO5 CLK, IO4 DI")

# --- K: Raspberry Pi header -----------------------------------------------------
box(230, 200, 297, 255, "K  Raspberry Pi Zero header")
# Pi GPIO defaults (about 50k): GPIO4 pulled up, so it drives BOOT (with IO9's
# internal pull-up, no R28); GPIO17 pulled down, so it drives EN: against R29
# 470k, EN sits at about 0.3 V (low below 0.25 x 3.3 V): the ESP32 stays off
# until the Pi drives GPIO17 high. Without the Pi, R29 pulls EN up.
PI_GND = (6, 9, 14, 20, 25, 30, 34, 39)
part("J3", "Connector_Generic:Conn_02x20_Odd_Even", "Pi header 2x20", 264, 229, {
    2: "PI_5V", 4: "PI_5V", **{n: "GND" for n in PI_GND},
    7: "PI_BOOT",   # GPIO4
    8: "PI_TXD",    # GPIO14, UART TXD
    10: "PI_RXD",   # GPIO15, UART RXD
    11: "PI_EN",    # GPIO17
}, rot=90, fields={"ref": (234, 228), "value": (234, 252)})
# --- L: Pi signals and power (where basic has block I) ----------------------------
box(302, 200, 405, 250, "L  Pi: UART, EN, BOOT, power")
stack(325, 212, [
    ("R49", R, "1k", "PI_TXD", "UART0_RX"),
    ("R50", R, "1k", "UART0_TX", "PI_RXD"),
    ("R51", R, "1k", "PI_EN", "ESP_EN"),
    ("R52", R, "1k", "PI_BOOT", "BOOT"),
])
stack(365, 212, [("D10", DS, "1N5819WS", "VBUS", "PI_5V")])
stack(365, 224, [("R53", R, "100k", "PI_5V", "GND")])
# USB path: AO3401A SOT-23 pins 1 G, 2 S, 3 D
part("Q6", "Transistor_FET:AO3401A", "AO3401A", 380, 236, {1: "PI_5V", 2: "VBUS", 3: "USB_VBUS"})
part("#FLG05", "power:PWR_FLAG", "PWR_FLAG", 395, 241, {1: "VBUS"})
text(304, 243, "Pi 3V3, ID_SD/ID_SC, I2C, other GPIOs: unused")

write(HERE, "openebus adapter basic, Raspberry Pi Zero HAT (sketch, untested)",
      "basic on a 65 x 30 mm uHAT board: USB, WiFi or the Pi's UART")
