"""Parts catalogue: schematic value -> part ordered from JLCPCB (LCSC number).

Tier: "basic" and "preferred" parts carry no extra fee; every "extended" part
type costs a one-off fee per order; "tht" parts are through-hole (extended,
or soldered by hand); "none" is not stocked by JLCPCB; "dnp" is not populated
(marked DNP, excluded from the BOM).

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
    "75R": _r("750J", "C4275"),
    "560R": _r("5600", "C23204"),
    "1k": _r("1001", "C21190"),
    "1k2": _r("1201", "C22765"),
    "2k2": _r("2201", "C4190"),
    "4k7": _r("4701", "C23162"),
    "5k1": _r("5101", "C23186"),
    "10k": _r("1002", "C25804"),
    "22k": _r("2202", "C31850"),
    "33k": _r("3302", "C4216"),
    "47k": _r("4702", "C25819"),
    "68k": _r("6802", "C23231"),
    "100k": _r("1003", "C25803"),
    "150k": _r("1503", "C22807"),
    "200k": _r("2003", "C25811"),
    "220k": _r("2203", "C22961"),
    "270k": _r("2703", "C22965", "preferred"),
    "470k": _r("4703", "C23178"),
    "1M": _r("1004", "C22935"),
    "3M": _r("3004", "C23156", "preferred"),
    "5M1": _r("5104", "C13320", "preferred"),
    "33R 0805": ("0805W8F330JT5E", "C17634", "basic", "0805", R0805),
    # --- ceramic capacitors
    "47p": ("CL10C470JB8NNNC", "C1671", "basic", "0603 50V C0G", C0603),
    "1n": ("CL10B102KB8NNNC", "C1588", "basic", "0603 50V X7R", C0603),
    "100n": ("CC0603KRX7R9BB104", "C14663", "basic", "0603 50V X7R", C0603),
    "1u": ("CL10A105KB8NNNC", "C15849", "basic", "0603 50V X5R", C0603),
    "4u7": ("CL10A475KO8NNNC", "C19666", "basic", "0603 16V X5R", C0603),
    "10u": ("CL10A106MA8NRNC", "C96446", "basic", "0603 25V X5R", C0603),
    "22u": ("CL21A226MAQNNNE", "C45783", "basic", "0805 25V X5R", C0805),
    "47u": ("CL31A476MPHNNNE", "C96123", "basic", "1206 10V X5R", C1206),
    # --- diodes
    "SMAJ24CA": ("SMAJ24CA", "C19077542", "preferred", "SMA", "Diode_SMD:D_SMA"),
    "MB10S": ("MB10S-50MIL", "C2488", "basic", "MBS", "Package_TO_SOT_SMD:TO-269AA"),
    "BZT52C12": ("BZT52C12", "C19077410", "preferred", "SOD-123", "Diode_SMD:D_SOD-123"),
    "1N5819WS": ("1N5819WS", "C191023", "basic", "SOD-323", "Diode_SMD:D_SOD-323"),
    "SM4007PL": ("SM4007PL", "C64898", "basic", "SOD-123FL", "Diode_SMD:D_SOD-123F"),
    "BAT54C": ("BAT54C,215", "C37704", "preferred", "SOT-23", None),
    "7V5 1W (1SMA4737A)": ("1SMA4737A", "C19077478", "preferred", "SMA", "Diode_SMD:D_SMA"),
    "SRV05-4": ("SRV05-4-P-T7", "C85364", "preferred", "SOT-23-6", None),
    "red (TX)": ("KT-0603R", "C2286", "basic", "0603", "LED_SMD:LED_0603_1608Metric"),
    "green (RX)": ("KT-0805G", "C2297", "basic", "0805", "LED_SMD:LED_0805_2012Metric"),
    "yellow (status)": ("NCD0603Y2", "C89811", "preferred", "0603", "LED_SMD:LED_0603_1608Metric"),
    # --- transistors
    "BSS138": ("BSS138", "C7420339", "preferred", "SOT-23", None),
    "MMBT5401": ("MMBT5401", "C8326", "basic", "SOT-23", None),
    "MMBT3906": ("MMBT3906", "C7420354", "preferred", "SOT-23", None),
    "MMBT3904": ("MMBT3904", "C20526", "basic", "SOT-23", None),
    "DMP6185SE (60V P-FET)": ("DMP6185SE-13", "C177038", "extended", "SOT-223", "Package_TO_SOT_SMD:SOT-223-3_TabPin2"),
    # --- ICs
    "CJ431": ("CJ431", "C3113", "basic", "SOT-23", "Package_TO_SOT_SMD:SOT-23"),
    "LM393": ("LM393DR2G", "C7955", "basic", "SOIC-8", "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm"),
    "SY8089AAAC": ("SY8089AAAC", "C78988", "extended", "SOT-23-5", "Package_TO_SOT_SMD:SOT-23-5"),
    "AMS1117-3.3": ("AMS1117-3.3", "C6186", "basic", "SOT-223", None),
    "TLP2355": ("TLP2355(TPL,E", "C99485", "extended", "SO6", None),
    "ESP32-C3-MINI-1": ("ESP32-C3-MINI-1-H4X", "C41349510", "extended", "module 13.2x16.6", "openebus_jlc:WIFIM-SMD_ESP32-C3-MINI-1"),
    # --- other
    "2u2 2.8A": ("NR4020S2R2MT", "C28642349", "extended", "4x4 mm", "openebus_jlc:IND-SMD_L4.0-W4.0"),
    "USB-C": ("TYPE-C-31-M-12", "C165948", "extended", "16 pin", "Connector_USB:USB_C_Receptacle_HRO_TYPE-C-31-M-12"),
    "RESET": ("TS-1088-AR02016", "C720477", "basic", "4x3 mm", "Button_Switch_SMD:SW_SPST_TS-1088-xR020"),
    "BOOT": ("TS-1088-AR02016", "C720477", "basic", "4x3 mm", "Button_Switch_SMD:SW_SPST_TS-1088-xR020"),
    "eBUS": ("WJ500V-5.08-2P", "C8465", "tht", "pitch 5.08 mm", "openebus_jlc:CONN-TH_2P-P5.00_WJ500V-5.08-2P"),
    "UART0 debug": ("", "", "dnp", "1x4, pitch 2.54 mm", "Connector_PinHeader_2.54mm:PinHeader_1x04_P2.54mm_Vertical"),
    "0.47F 5.5V low-ESR": ("", "", "none", "radial", None),
}
