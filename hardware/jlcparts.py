"""Parts catalogue: schematic value -> part ordered from JLCPCB (LCSC number).

Tier: "basic" and "preferred" parts carry no extra fee; every "extended" part
type costs a one-off fee per order; "tht" parts are through-hole (extended,
or soldered by hand); "none" is not stocked by JLCPCB; "dnp" is not populated
(marked DNP, excluded from the BOM); "pad" is copper only (a test pad, no part,
excluded from the BOM).

Selected from the parts database of 2026-11-15 (in stock on that day).
"""

R0603, R0805 = "Resistor_SMD:R_0603_1608Metric", "Resistor_SMD:R_0805_2012Metric"
C0603, C0805, C1206 = (
    "Capacitor_SMD:C_0603_1608Metric", "Capacitor_SMD:C_0805_2012Metric", "Capacitor_SMD:C_1206_3216Metric")


def _r(code, lcsc, tier="basic"):
    return (f"0603WAF{code}T5E", lcsc, tier, "0603", R0603)


PARTS = {
    # value: (manufacturer part number, LCSC number, tier, package, KiCad footprint or None)
    # --- resistors, 1 %, 0603 unless noted
    "68R": _r("680J", "C27592", "preferred"),
    "0R": _r("0000", "C21189"),  # link
    "33R": _r("330J", "C23140"),
    "75R": _r("750J", "C4275"),
    "560R": _r("5600", "C23204"),
    "1k": _r("1001", "C21190"),
    "1k2": _r("1201", "C22765"),
    "2k2": _r("2201", "C4190"),
    "4k7": _r("4701", "C23162"),
    "5k1": _r("5101", "C23186"),
    "10k": _r("1002", "C25804"),
    "22k": _r("2202", "C31850"),
    "51k": _r("5102", "C23196"),
    "33k": _r("3302", "C4216"),
    "47k": _r("4702", "C25819"),
    "68k": _r("6802", "C23231"),
    "82k": _r("8202", "C23254"),
    "100k": _r("1003", "C25803"),
    "150k": _r("1503", "C22807"),
    "200k": _r("2003", "C25811"),
    "220k": _r("2203", "C22961"),
    "270k": _r("2703", "C22965", "preferred"),
    "300k": _r("3003", "C23024"),
    "470k": _r("4703", "C23178"),
    "1M": _r("1004", "C22935"),
    "2M": _r("2004", "C22976"),
    "3M": _r("3004", "C23156", "preferred"),
    "5M1": _r("5104", "C13320", "preferred"),
    "33R 0805": ("0805W8F330JT5E", "C17634", "basic", "0805", R0805),
    # --- ceramic capacitors
    "47p": ("CL10C470JB8NNNC", "C1671", "basic", "0603 50V C0G", C0603),
    "100p": ("CL10C101JB8NNNC", "C14858", "basic", "0603 50V C0G", C0603),
    "1n": ("CL10B102KB8NNNC", "C1588", "basic", "0603 50V X7R", C0603),
    "100n": ("CC0603KRX7R9BB104", "C14663", "basic", "0603 50V X7R", C0603),
    "47n": ("CL10B473KB8NNNC", "C1622", "basic", "0603 50V X7R", C0603),
    "1u": ("CL10A105KB8NNNC", "C15849", "basic", "0603 50V X5R", C0603),
    "4u7": ("CL10A475KO8NNNC", "C19666", "basic", "0603 16V X5R", C0603),
    "10u": ("CL10A106MA8NRNC", "C96446", "basic", "0603 25V X5R", C0603),
    "22u": ("CL21A226MAQNNNE", "C45783", "basic", "0805 25V X5R", C0805),
    "47u": ("CL31A476MPHNNNE", "C96123", "basic", "1206 10V X5R", C1206),
    # --- diodes
    "SMF24CA": ("SMF24CA", "C19077515", "preferred", "SOD-123FL", "Diode_SMD:D_SOD-123F"),
    "BAV99": ("BAV99,215", "C2500", "basic", "SOT-23", None),
    "BZT52C12": ("BZT52C12", "C19077410", "preferred", "SOD-123", "Diode_SMD:D_SOD-123"),
    "1N5819WS": ("1N5819WS", "C191023", "basic", "SOD-323", "Diode_SMD:D_SOD-323"),
    "SM4007PL": ("SM4007PL", "C64898", "basic", "SOD-123FL", "Diode_SMD:D_SOD-123F"),
    "BAT54C": ("BAT54C,215", "C37704", "preferred", "SOT-23", None),
    "7V5 1W (MM1W7V5)": ("MM1W7V5", "C22435097", "preferred", "SOD-123", "Diode_SMD:D_SOD-123"),
    "1N4148WS": ("1N4148WS", "C2128", "basic", "SOD-323", "Diode_SMD:D_SOD-323"),
    "SRV05-4": ("SRV05-4-P-T7", "C85364", "preferred", "SOT-23-6", None),
    "red (TX)": ("KT-0603R", "C2286", "basic", "0603", "LED_SMD:LED_0603_1608Metric"),
    "green (RX)": ("KT-0805G", "C2297", "basic", "0805", "LED_SMD:LED_0805_2012Metric"),
    "yellow (status)": ("NCD0603Y2", "C89811", "preferred", "0603", "LED_SMD:LED_0603_1608Metric"),
    "yellow 0805 (status)": ("KT-0805Y", "C2296", "basic", "0805", "LED_SMD:LED_0805_2012Metric"),
    # --- transistors
    "BSS138": ("BSS138", "C7420339", "preferred", "SOT-23", None),
    "2N7002": ("2N7002", "C8545", "basic", "SOT-23", "Package_TO_SOT_SMD:SOT-23"),
    "MMBT5401": ("MMBT5401", "C8326", "basic", "SOT-23", None),
    "AO3401A": ("AO3401A", "C15127", "basic", "SOT-23", None),
    "MMBT3906": ("MMBT3906", "C7420354", "preferred", "SOT-23", None),
    "MMBT3904": ("MMBT3904", "C20526", "basic", "SOT-23", None),
    "DMP6185SE (60V P-FET)": ("DMP6185SE-13", "C177038", "extended", "SOT-223", "Package_TO_SOT_SMD:SOT-223-3_TabPin2"),
    # --- ICs
    "CJ431": ("CJ431", "C3113", "basic", "SOT-23", "Package_TO_SOT_SMD:SOT-23"),
    "LM393": ("LM393DR2G", "C7955", "basic", "SOIC-8", "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm"),
    "SY8089AAAC": ("SY8089AAAC", "C78988", "extended", "SOT-23-5", "Package_TO_SOT_SMD:SOT-23-5"),
    "AMS1117-3.3": ("AMS1117-3.3", "C6186", "basic", "SOT-223", None),
    # phototransistor optocoupler, CTR rank B: 130-260 % at 5 mA
    "LTV-217-B": ("LTV-217-B-G", "C115450", "basic", "SOP-4", "Package_SO:SOP-4_4.4x2.6mm_P1.27mm"),
    # 5 V -> 12 V unregulated, 1 W, 3 kV (EVISUN); needs 10 % load (84 mW)
    "B0512S-1WR3": ("B0512S-1WR3", "C7465188", "tht", "SIP-4", None),
    "ESP32-C3-MINI-1": ("ESP32-C3-MINI-1-H4X", "C41349510", "extended", "module 13.2x16.6", "openebus_jlc:WIFIM-SMD_ESP32-C3-MINI-1"),
    # WROOM-02: Economic PCBA possible (the MINI-1 is Standard PCBA only)
    "ESP32-C3-WROOM-02": ("ESP32-C3-WROOM-02-N4", "C2934560", "extended", "module 18x20", "openebus_jlc:ESP32-C3-WROOM-02"),
    # --- other
    "2u2 2.8A": ("NR4020S2R2MT", "C28642349", "extended", "4x4 mm", "openebus_jlc:IND-SMD_L4.0-W4.0"),
    "USB-C": ("TYPE-C-31-M-12", "C165948", "extended", "16 pin", "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12"),
    "RESET": ("TS-1088-AR02016", "C720477", "basic", "4x3 mm", "Button_Switch_SMD:SW_SPST_TS-1088-xR020"),
    "BOOT": ("TS-1088-AR02016", "C720477", "basic", "4x3 mm", "Button_Switch_SMD:SW_SPST_TS-1088-xR020"),
    "eBUS": ("WJ500V-5.08-2P", "C8465", "tht", "pitch 5.08 mm", "openebus_jlc:CONN-TH_2P-P5.00_WJ500V-5.08-2P"),
    "UART0 debug": ("", "", "dnp", "1x4, pitch 2.54 mm", "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical"),
    "test pad 1.5 mm": ("", "", "pad", "round, 1.5 mm", "TestPoint:TestPoint_Pad_D1.5mm"),
    "M3": ("", "", "pad", "hole 3.2 mm, no copper", "MountingHole:MountingHole_3.2mm_M3"),
    "M2.5": ("", "", "pad", "hole 2.7 mm, no copper", "MountingHole:MountingHole_2.7mm_M2.5"),
    # Raspberry Pi 40-pin header (basic-rpi0), on the board's back
    "Pi header 2x20": ("2.54-2*20", "C2977589", "tht", "2x20, pitch 2.54 mm, 8.5 mm high",
                       "Connector_PinSocket_2.54mm:PinSocket_2x20_P2.54mm_Vertical"),
    # Pi HAT ID EEPROM (basic-rpi0), not populated: parts named for a later build
    "24C32 (DNP)": ("AT24C32E-STUM-T", "C616256", "dnp", "SOT-23-5", "Package_TO_SOT_SMD:SOT-23-5"),
    "3k9 (DNP)": ("0603WAF3901T5E", "C23018", "dnp", "0603", R0603),
    "10k (DNP)": ("0603WAF1002T5E", "C25804", "dnp", "0603", R0603),
    "100n (DNP)": ("CC0603KRX7R9BB104", "C14663", "dnp", "0603 50V X7R", C0603),
    # basic-rpi0, plus-rpi0: SPI flash for data (definitions), not populated; 32 Mbit
    "P25D32SH (DNP)": ("P25D32SH-SSH-IT", "C50201867", "dnp", "SOP-8 150 mil",
                       "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm"),
    "0.47F 5.5V low-ESR": ("", "", "none", "radial", None),
}

R0402, C0402, LED0402 = (
    "Resistor_SMD:R_0402_1005Metric", "Capacitor_SMD:C_0402_1005Metric", "LED_SMD:LED_0402_1005Metric")


def _r4(code, lcsc, tier="basic"):
    return (f"0402WGF{code}TCE", lcsc, tier, "0402", R0402)


# plus/: 0402 wherever JLCPCB stocks the value as a basic part; the same value
# names as PARTS, so the circuit reads the same. Selected 2026-12-05.
PARTS_PLUS = {
    **PARTS,
    # --- resistors, 1 %, 0402
    "330R": _r4("3300", "C25104"),
    "470R": _r4("4700", "C25117"),
    "1k": _r4("1001", "C11702"),
    "4k7": _r4("4701", "C25900"),
    "5k1": _r4("5101", "C25905"),
    "10k": _r4("1002", "C25744"),
    "22k": _r4("2202", "C25768"),
    "51k": _r4("5102", "C25794"),
    "100k": _r4("1003", "C25741"),
    "200k": _r4("2003", "C25764"),
    "1M": _r4("1004", "C26083"),
    "470k": _r4("4703", "C25790"),
    "4k7 (DNP)": (*_r4("4701", "C25900")[:2], "dnp", *_r4("4701", "C25900")[3:]),  # plus-rpi0 ID EEPROM
    "10k (DNP 0402)": (*_r4("1002", "C25744")[:2], "dnp", *_r4("1002", "C25744")[3:]),
    # --- ceramic capacitors, 0402
    "47p": ("0402CG470J500NT", "C1567", "basic", "0402 50V C0G", C0402),
    "100n": ("CL05B104KB54PNC", "C307331", "basic", "0402 50V X7R", C0402),
    "1u": ("CL05A105KA5NQNC", "C52923", "basic", "0402 25V X5R", C0402),
    "4u7": ("CL05A475MP5NRNC", "C23733", "basic", "0402 10V X5R", C0402),
    "10u": ("CL05A106MQ5NUNC", "C15525", "basic", "0402 6.3V X5R", C0402),  # 3.3 V rails only
    "10u 25V": PARTS["10u"],  # 0603, for the 5 V rails
    "100n (DNP 0402)": ("CL05B104KB54PNC", "C307331", "dnp", "0402 50V X7R", C0402),
    # --- LEDs, 0402 (no 0402 LED is a basic part)
    "green (bus)": ("XL-1005UGC", "C965793", "extended", "0402", LED0402),
    "yellow (network)": ("XL-1005UYC", "C25503856", "extended", "0402", LED0402),
    "red (error)": ("XL-1005SURC", "C25503345", "extended", "0402", LED0402),
    # --- semiconductors
    "2N7002K": ("2N7002K", "C22379475", "preferred", "SOT-23", "Package_TO_SOT_SMD:SOT-23"),
    "HT7533-1": ("HT7533-1", "C14289", "basic", "SOT-89", None),
    "TLV75533P": ("TLV75533PDBVR", "C404027", "extended", "SOT-23-5", None),
    # default output low: the transmitter stays off while the logic side is unpowered
    # digital isolator (2 channels A->B, 1 B->A) with a regulated isolated 5 V supply
    "CA-IS2631HA": ("CA-IS2631HA", "C18186271", "extended", "LGA-16 4.65x5.2",
                    "openebus_jlc:COMM-SMD_CA-IS2631HA"),
    "B0505S-1WR3": ("B0505S-1WR3", "C7465178", "tht", "SIP-4", None),  # EVISUN, 1.5 kV
    "ESP32-C6-MINI-1": ("ESP32-C6-MINI-1-H4", "C6553337", "extended", "module 13.2x16.6", None),
}

# KiCad footprint -> (rotation offset in degrees, position offset "x,y" in mm) that
# turns the KiCad origin/orientation into JLCPCB's (the EasyEDA footprint of the
# ordered part). Written as the "FT Rotation Offset"/"FT Position Offset" fields
# read by the Fabrication Toolkit plugin; the position offset is in footprint
# coordinates at 0 degrees, y pointing up.
JLC_CORRECTIONS = {
    # LTV-217 (C115450): EasyEDA has pin 1 bottom right, KiCad top left
    "Package_SO:SOP-4_4.4x2.6mm_P1.27mm": (180, None),
    # TYPE-C-31-M-12 (C165948): EasyEDA origin is 1.39 mm closer to the contact pads
    # (locating holes 1.21 mm from the origin towards the pads instead of 2.60 mm)
    "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12": (0, "0,1.39"),
}
