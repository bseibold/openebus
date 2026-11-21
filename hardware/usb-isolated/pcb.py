#!/usr/bin/env python3
"""Board for the USB-powered, isolated adapter: placement, outline, zones, rules.

Not routed. Run after gen.py: python3 pcb.py (overwrites the .kicad_pcb, so any
routing done in KiCad is lost; after routing, use KiCad's "Update PCB from
Schematic" instead of running this again).
"""

import json
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

import pcbnew

HERE = Path(__file__).resolve().parent
PROJECT = "openebus-adapter-usb"
LIB = HERE.parent / "lib"
mm = pcbnew.FromMM

# ------------------------------------------------------------------ geometry
# Board coordinates in mm, origin = top left corner of the board.
W, H = 64.0, 42.0
OX, OY = 100.0, 100.0  # where the board sits on KiCad's page
XB = 33.0              # centre of the isolation barrier
GAP = 5.0              # barrier width: no copper (optocoupler pads are 5.1 mm apart)

# ref: (x, y, rotation in degrees, bottom side?) ; rotation counter-clockwise
PLACE = {
    # ---- ESP / USB side (left) -------------------------------------------
    "U5": (12.0, 11.03, 0),          # antenna at the top edge
    "C15": (3.0, 8.6, 0), "C14": (3.0, 10.3, 0), "R26": (3.0, 12.0, 0),
    "R29": (3.0, 13.7, 0), "C13": (3.0, 15.4, 0),
    "SW1": (2.5, 21.5, 90), "SW2": (2.5, 29.0, 90), "R28": (6.3, 25.5, 90),
    "D8": (9.0, 19.0, 0), "D9": (13.0, 19.0, 0), "D10": (17.0, 19.0, 0),
    "R32": (9.0, 21.0, 0), "R33": (13.0, 21.0, 0), "R34": (17.0, 21.0, 0),
    "R27": (17.0, 23.0, 0),
    "J3": (22.5, 9.0, 0),
    "J2": (14.0, None, 0),           # y: front flush with the bottom edge
    "U9": (14.0, 29.5, 0), "R17": (8.0, 30.5, 90), "R18": (20.0, 30.5, 90),
    "U3": (24.0, 37.0, 0), "C7": (22.5, 31.5, 0), "C8": (27.0, 32.0, 0),
    "R40": (26.0, 19.7, 0), "R41": (26.0, 21.6, 0), "C24": (27.2, 28.7, 90),
    # ---- isolation ---------------------------------------------------------
    "U7": (XB, 14.0, 180),           # RX: LED right (bus side), output left
    "U6": (XB, 22.0, 0),             # TX: LED left (ESP side), output right
    # ---- bus side (right) --------------------------------------------------
    "J1": (59.4, 7.0, 90),           # wire entry at the right edge
    "D1": (51.9, 7.0, 90), "D2": (57.5, 17.5, 0), "D7": (57.5, 25.0, 0),
    # receiver: U4 turned so that its output (pin 7) faces the LED of U7
    "U4": (41.5, 12.0, 180),
    "R19": (47.6, 6.7, 0), "R20": (47.6, 8.5, 0), "C10": (47.6, 10.3, 0),
    "R21": (47.6, 12.1, 0), "R47": (47.6, 13.9, 0),
    "R22": (39.0, 16.4, 0), "C12": (42.5, 16.4, 0),
    # bus-side 5 V: shunt regulator (also the 2.5 V reference of U4)
    "U8": (46.5, 18.0, 0), "C21": (50.0, 18.0, 90), "R7": (46.5, 21.0, 0), "R8": (49.8, 21.0, 0),
    "C23": (38.6, 19.3, 90),
    # transmitter
    "R24": (39.5, 23.0, 0), "Q5": (43.5, 23.5, 0), "R25": (43.5, 26.6, 0),
    # constant-current source from the bus
    "Q1": (44.0, 31.0, 0), "Q2": (48.5, 31.0, 0), "R1": (44.0, 35.0, 0), "R2": (48.5, 35.0, 0),
}

# ------------------------------------------------------------------ netlist


def read_netlist():
    sch = HERE / f"{PROJECT}.kicad_sch"
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp) / "net.xml"
        subprocess.run(["kicad-cli", "sch", "export", "netlist", "--format", "kicadxml", "-o", str(out), str(sch)],
                       check=True, capture_output=True)
        root = ET.parse(out).getroot()
    comps = {}
    for c in root.iter("comp"):
        ref = c.get("ref")
        if ref.startswith("#"):
            continue
        fields = {f.get("name"): (f.text or "") for f in c.iter("field")}
        props = {p.get("name"): p.get("value") for p in c.findall("property")}
        comps[ref] = {
            "value": c.findtext("value"),
            "footprint": c.findtext("footprint"),
            "fields": fields,
            "dnp": "dnp" in props,
            "exclude_from_bom": "exclude_from_bom" in props,
            "uuid": c.find("tstamps").text.split()[0],
        }
    pads = {}  # (ref, pad) -> net
    for net in root.iter("net"):
        name = net.get("name").lstrip("/")
        for node in net.iter("node"):
            pads[(node.get("ref"), node.get("pin"))] = name
    return comps, pads


def load_footprint(fpid):
    lib, name = fpid.split(":")
    path = LIB / f"{lib}.pretty" if lib == "openebus_jlc" else Path(f"/usr/share/kicad/footprints/{lib}.pretty")
    fp = pcbnew.FootprintLoad(str(path), name)
    assert fp, fpid
    fp.SetFPID(pcbnew.LIB_ID(lib, name))
    return fp


def pt(x, y):
    return pcbnew.VECTOR2I(mm(OX + x), mm(OY + y))


def fab_front(fp):
    """Largest y of the footprint's fabrication outline (connector front)."""
    ys = [g.GetBoundingBox().GetBottom() for g in fp.GraphicalItems() if g.GetLayer() == pcbnew.F_Fab]
    return pcbnew.ToMM(max(ys))


# ------------------------------------------------------------------ board


def polygon(points):
    chain = pcbnew.SHAPE_LINE_CHAIN()
    for x, y in points:
        chain.Append(pt(x, y))
    chain.SetClosed(True)
    return chain


def rect(x1, y1, x2, y2):
    return polygon([(x1, y1), (x2, y1), (x2, y2), (x1, y2)])


def add_zone(board, net, layer, outline, priority=0):
    z = pcbnew.ZONE(board)
    z.SetLayer(layer)
    z.SetNet(board.FindNet(net))
    z.Outline().AddOutline(outline)
    z.SetAssignedPriority(priority)
    z.SetLocalClearance(mm(0.3))
    z.SetMinThickness(mm(0.25))
    z.SetThermalReliefGap(mm(0.3))
    z.SetThermalReliefSpokeWidth(mm(0.4))
    z.SetPadConnection(pcbnew.ZONE_CONNECTION_THERMAL)
    z.SetZoneName(f"{net} {board.GetLayerName(layer)}")
    board.Add(z)
    return z


def add_keepout(board, name, outline, footprints_allowed=True):
    z = pcbnew.ZONE(board)
    z.SetIsRuleArea(True)
    z.SetLayerSet(pcbnew.LSET.AllCuMask())
    z.SetDoNotAllowTracks(True)
    z.SetDoNotAllowVias(True)
    z.SetDoNotAllowCopperPour(True)
    z.SetDoNotAllowPads(not footprints_allowed)
    z.SetDoNotAllowFootprints(False)
    z.SetZoneName(name)
    z.Outline().AddOutline(outline)
    board.Add(z)


def add_line(board, layer, x1, y1, x2, y2, width=0.15):
    s = pcbnew.PCB_SHAPE(board)
    s.SetShape(pcbnew.SHAPE_T_SEGMENT)
    s.SetLayer(layer)
    s.SetStart(pt(x1, y1))
    s.SetEnd(pt(x2, y2))
    s.SetWidth(mm(width))
    board.Add(s)


def add_text(board, layer, x, y, s, size=1.0, rot=0):
    t = pcbnew.PCB_TEXT(board)
    t.SetText(s)
    t.SetLayer(layer)
    t.SetPosition(pt(x, y))
    t.SetTextSize(pcbnew.VECTOR2I(mm(size), mm(size)))
    t.SetTextThickness(mm(size * 0.15))
    t.SetTextAngleDegrees(rot)
    if layer == pcbnew.B_SilkS:
        t.SetMirrored(True)
    board.Add(t)


def build():
    comps, pads = read_netlist()
    missing = sorted(set(comps) - set(PLACE))
    assert not missing, f"no placement for {missing}"

    path = HERE / f"{PROJECT}.kicad_pcb"
    board = pcbnew.NewBoard(str(path))
    board.SetCopperLayerCount(2)

    for name in sorted(set(pads.values())):
        board.Add(pcbnew.NETINFO_ITEM(board, name))

    for ref, c in sorted(comps.items()):
        fp = load_footprint(c["footprint"])
        fp.SetReference(ref)
        fp.SetValue(c["value"])
        fp.SetPath(pcbnew.KIID_PATH(f"/{c['uuid']}"))
        for key in ("LCSC", "MPN"):
            if c["fields"].get(key):
                fp.SetField(key, c["fields"][key])
                fp.GetFieldByName(key).SetVisible(False)
        fp.SetDNP(c["dnp"])
        fp.SetExcludedFromBOM(c["exclude_from_bom"])
        fp.SetExcludedFromPosFiles(c["dnp"])
        x, y, rot = PLACE[ref]
        if y is None:  # connector: front edge on the bottom board edge
            y = H - fab_front(fp)
        board.Add(fp)
        fp.SetPosition(pt(x, y))
        fp.SetOrientationDegrees(rot)
        for pad in fp.Pads():
            net = pads.get((ref, pad.GetNumber()))
            if net:
                pad.SetNet(board.FindNet(net))
        fp.Reference().SetTextSize(pcbnew.VECTOR2I(mm(0.8), mm(0.8)))
        fp.Reference().SetTextThickness(mm(0.12))
        if ref.startswith("SW"):
            fp.Reference().SetPosition(pt(x + 3.2, y))
            fp.Reference().SetTextAngleDegrees(90)
        if ref[0] in "RC" or ref in ("D8", "D9", "D10"):
            fp.Reference().SetLayer(pcbnew.F_Fab)  # small parts: designator on the assembly layer only

    # outline
    for x1, y1, x2, y2 in ((0, 0, W, 0), (W, 0, W, H), (W, H, 0, H), (0, H, 0, 0)):
        add_line(board, pcbnew.Edge_Cuts, x1, y1, x2, y2, 0.1)

    # copper zones: GND left, GND_ISO right, both layers
    left, right = XB - GAP / 2, XB + GAP / 2
    for layer in (pcbnew.F_Cu, pcbnew.B_Cu):
        add_zone(board, "GND", layer, rect(0, 0, left, H))
        add_zone(board, "GND_ISO", layer, rect(right, 0, W, H))

    # isolation barrier: no copper of any kind across the full board height
    add_keepout(board, "isolation barrier", rect(left, 0, right, H))
    add_line(board, pcbnew.F_SilkS, XB, 0.8, XB, 2.0, 0.2)
    add_text(board, pcbnew.F_SilkS, XB, 6.5, "ISOLATION", 0.9, 90)
    add_line(board, pcbnew.F_SilkS, XB, 25.5, XB, H - 0.8, 0.2)

    # antenna: no copper under and beside the module's antenna (all layers)
    u5x, u5y, _ = PLACE["U5"]
    add_keepout(board, "antenna", rect(0, 0, u5x + 6.62 + 4.0, u5y - 5.6))

    add_text(board, pcbnew.F_SilkS, 48.0, 40.5, "openebus USB isolated r0.1", 0.9)
    add_text(board, pcbnew.F_SilkS, 47.6, 3.6, "eBUS", 1.0)

    pcbnew.SaveBoard(str(path), board)
    return path


def refill(path):
    """Reload with the project's rules (written after the first save) and fill the zones."""
    board = pcbnew.LoadBoard(str(path))
    pcbnew.ZONE_FILLER(board).Fill(board.Zones())
    pcbnew.SaveBoard(str(path), board)


# ------------------------------------------------------------------ rules
# JLCPCB 2-layer standard process, with margin.
RULES = {
    "min_clearance": 0.15, "min_track_width": 0.15, "min_via_diameter": 0.5, "min_via_annular_width": 0.1,
    "min_through_hole_diameter": 0.3, "min_hole_to_hole": 0.5, "min_hole_clearance": 0.25,
    "min_copper_edge_clearance": 0.3, "min_silk_clearance": 0.0, "min_text_height": 0.8,
    "min_text_thickness": 0.12, "solder_mask_to_copper_clearance": 0.0,
}
BUS_POWER = ["EBUS_A", "EBUS_B", "EBUS+", "GND_ISO", "+5V_ISO", "TX_Z", "CS_E"]
BUS_SIGNAL = ["CS_B", "RX_DIV", "RX_CMP", "RX_REF", "RXLED_A", "RXLED_K", "TX_ISO", "TX_GATE"]
POWER = ["VBUS", "+3V3", "GND"]


def netclass(name, track, clearance=0.2):
    return {"name": name, "clearance": clearance, "track_width": track, "via_diameter": 0.6, "via_drill": 0.3,
            "microvia_diameter": 0.3, "microvia_drill": 0.1, "diff_pair_width": 0.2, "diff_pair_gap": 0.25,
            "diff_pair_via_gap": 0.25, "bus_width": 12, "wire_width": 6, "line_style": 0,
            "pcb_color": "rgba(0, 0, 0, 0.000)", "schematic_color": "rgba(0, 0, 0, 0.000)", "priority": 0}


def write_rules():
    pro = HERE / f"{PROJECT}.kicad_pro"
    d = json.loads(pro.read_text())
    d["board"]["design_settings"]["rules"].update(RULES)
    default = netclass("Default", 0.25)
    default["priority"] = 2147483647
    classes = [default, netclass("Power", 0.5), netclass("Bus", 0.25), netclass("BusPower", 0.5)]
    for i, c in enumerate(classes[1:]):
        c["priority"] = i
    d["net_settings"]["classes"] = classes
    d["net_settings"]["netclass_patterns"] = (
        [{"netclass": "Power", "pattern": n} for n in POWER]
        + [{"netclass": "Bus", "pattern": n} for n in BUS_SIGNAL]
        + [{"netclass": "BusPower", "pattern": n} for n in BUS_POWER]
    )
    pro.write_text(json.dumps(d, indent=2) + "\n")
    # 5 mm between the two sides (creepage on the board surface), wherever copper meets
    (HERE / f"{PROJECT}.kicad_dru").write_text("""(version 1)

(rule "isolation"
  (condition "(A.NetClass == 'Bus' || A.NetClass == 'BusPower') && B.NetName != '' && B.NetClass != 'Bus' && B.NetClass != 'BusPower'")
  (constraint clearance (min 5mm)))
""")


if __name__ == "__main__":
    p = build()
    write_rules()
    refill(p)
    print(f"{p.name} written")
    sys.exit(0)
