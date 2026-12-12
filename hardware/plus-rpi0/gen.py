#!/usr/bin/env python3
"""plus as a Raspberry Pi Zero HAT (uHAT size, 65 x 30 mm). Run: python3 gen.py

The circuit is plus's (../plus/gen.py, imported), with differences that gen.py
switches on when imported: IO8 tied to +3V3 instead of the pull-up R27, no
pull-up R28 on BOOT, R29/C13 470k/100n on EN, and USB's VBUS on its own net,
USB_VBUS. Plus block K: the Pi's 40-pin header (2x20 socket, on the board's
back) and the ID EEPROM (not populated), and block L: the Pi's signals and
power, as on basic-rpi0. Powering from USB with the Pi attached is not
supported (the unpowered Pi's pins would pull EN and BOOT low).
  - UART: the Pi's UART (GPIO14 TXD, GPIO15 RXD) to the ESP32's UART0 (IO16,
    IO17); the Pi can flash the module (esptool) through GPIO17 (EN) and GPIO4
    (BOOT).
  - Power: the Pi's 5 V through a Schottky diode (D11) into VBUS; USB through
    a P-FET (Q6, drain at USB, source at VBUS), its gate on PI_5V, pulled to
    GND by R53: without the Pi it is on, with the Pi it is off and its body
    diode blocks VBUS from the USB port. From the Pi, VBUS is about 4.6 V:
    enough for the TLV75533P; U6's isolated 5 V may come out lower than with
    5 V in (the bus side works down to about 4 V).
  - 1k in every signal line (R49-R52): limits the current when only one of
    Pi and ESP32 is powered, and when the BOOT button pulls against GPIO4.
"""

import importlib.util
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from jlcparts import PARTS_PLUS  # noqa: E402
from schgen import C, DS, R, box, decouple, init, part, stack, text, write  # noqa: E402

init("openebus-adapter-plus-rpi0", PARTS_PLUS, stable_ids=True)

# plus's circuit, blocks A-H
spec = importlib.util.spec_from_file_location("plus_circuit", HERE.parent / "plus" / "gen.py")
spec.loader.exec_module(importlib.util.module_from_spec(spec))

# --- in block G: SPI flash for data (definitions), not populated -----------------
# 32 Mbit, standard SPI on IO0/IO1/IO4/IO5 (GP-SPI2 through the GPIO matrix, up
# to about 40 MHz); WP and HOLD tied high; R57 keeps it deselected while IO1 floats.
part("U11", "Memory_Flash:W25Q32JVSS", "P25D32SH", 75, 262, {
    1: "FLASH_CS", 2: "FLASH_DO", 3: "+3V3", 4: "GND", 5: "FLASH_DI", 6: "FLASH_CLK", 7: "+3V3", 8: "+3V3",
}, key="P25D32SH (DNP)")
decouple("C28", "100n", "+3V3", "GND", 45, 256, ("U11", 8), key="100n (DNP 0402)")
stack(25, 256, [("R57", R, "10k", "+3V3", "FLASH_CS", "10k (DNP 0402)")])
text(18, 274, "U11: SPI flash for data, DNP\nIO1 CS, IO0 DO, IO5 CLK, IO4 DI")

# --- K: Raspberry Pi header -----------------------------------------------------
box(230, 200, 297, 285, "K  Raspberry Pi Zero header")
# Pi GPIO defaults (about 50k): GPIO4 pulled up, so it drives BOOT (with IO9's
# internal pull-up, no R28); GPIO17 pulled down, so it drives EN: against R29
# 470k, EN sits at about 0.3 V: the ESP32 stays off until the Pi drives GPIO17
# high. Without the Pi, R29 pulls EN up.
PI_GND = (6, 9, 14, 20, 25, 30, 34, 39)
part("J3", "Connector_Generic:Conn_02x20_Odd_Even", "Pi header 2x20", 264, 229, {
    1: "PI_3V3", 17: "PI_3V3", 27: "ID_SD", 28: "ID_SC",  # 3V3 and ID: EEPROM only
    2: "PI_5V", 4: "PI_5V", **{n: "GND" for n in PI_GND},
    7: "PI_BOOT",   # GPIO4
    8: "PI_TXD",    # GPIO14, UART TXD
    10: "PI_RXD",   # GPIO15, UART RXD
    11: "PI_EN",    # GPIO17
}, rot=90, fields={"ref": (234, 228), "value": (234, 252)})
# ID EEPROM as in the Pi's HAT reference circuit, not populated (DNP): 24C32 in
# SOT-23-5 (AT24C32E-STUM, address fixed at 0x50), on the Pi's 3.3 V; WP pulled
# up (write-protected), TP6 to GND to write it. 4k7 pull-ups (the reference: 3k9).
part("U10", "Memory_EEPROM:AT24CS32-STUM", "24C32", 252, 268,
     {1: "ID_SC", 2: "GND", 3: "ID_SD", 4: "PI_3V3", 5: "ID_WP"}, key="24C32 (DNP)")
stack(285, 252, [
    ("R54", R, "4k7", "PI_3V3", "ID_SD", "4k7 (DNP)"),
    ("R55", R, "4k7", "PI_3V3", "ID_SC", "4k7 (DNP)"),
    ("R56", R, "10k", "PI_3V3", "ID_WP", "10k (DNP 0402)"),
    ("C27", C, "100n", "PI_3V3", "GND", "100n (DNP 0402)"),
])

# --- L: Pi signals and power (below block D) -------------------------------------
box(305, 152, 405, 195, "L  Pi: UART, EN, BOOT, power, holes")
stack(325, 165, [
    ("R49", R, "1k", "PI_TXD", "UART0_RX"),
    ("R50", R, "1k", "UART0_TX", "PI_RXD"),
    ("R51", R, "1k", "PI_EN", "ESP_EN"),
    ("R52", R, "1k", "PI_BOOT", "BOOT"),
])
stack(365, 165, [("D11", DS, "1N5819WS", "VBUS", "PI_5V")])
stack(365, 175, [("R53", R, "100k", "PI_5V", "GND")])
# USB path: AO3401A SOT-23 pins 1 G, 2 S, 3 D
part("Q6", "Transistor_FET:AO3401A", "AO3401A", 390, 172, {1: "PI_5V", 2: "VBUS", 3: "USB_VBUS"})
part("#FLG05", "power:PWR_FLAG", "PWR_FLAG", 399, 186, {1: "VBUS"})
part("#FLG06", "power:PWR_FLAG", "PWR_FLAG", 380, 183, {1: "PI_3V3"})
part("TP6", "Connector:TestPoint", "WP", 344, 183, {1: "ID_WP"}, key="test pad 1.5 mm")  # ID EEPROM
for i in range(4):  # the Pi Zero's holes
    part(f"H{i + 1}", "Mechanical:MountingHole", "M2.5", 351 + 6.5 * i, 189, {})
text(305, 245, "Pi header: 3V3 feeds the ID EEPROM only; I2C, other GPIOs unused")

write(HERE, "openebus adapter plus, Raspberry Pi Zero HAT (sketch, untested)",
      "plus on a 65 x 30 mm uHAT board: USB, WiFi or the Pi's UART")
