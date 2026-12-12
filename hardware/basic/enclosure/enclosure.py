#!/usr/bin/env python3
"""3D-printable snap-fit enclosure for the basic board.

Run: uv run --with build123d --with shapely --with numpy python enclosure.py [--check]

Reads the board outline, the footprint positions and (with --check) the 3D
model sizes from ../openebus-adapter-basic.kicad_pcb, so small placement
changes carry over. Writes into this folder:
  openebus-basic-base.step / .stl   the base; the board drops into it
  openebus-basic-lid.step / .stl    the lid; the STL is flipped for printing
The STEP files are in board coordinates: x as in KiCad, y = -y(KiCad),
z = 0 at the board's top surface. --check also lists every part that would
collide with the enclosure.

Base: the board rests on a ledge along its edges, and rods through the four
screw holes place it (they hold nothing). A tongue (the inner part of the wall) rises above the
board, and the lid's skirt slides over it and snaps onto bumps on its outer
face. The lid holds the board down through ridges along the free stretches
of its edges, posts on the ESP32's shield, its
ceiling over PS1 (variant dcdc) and its front wall over the USB receptacle.
Front (top edge in KiCad): USB-C opening, terminal block (open at the front
and top: the screws are reached from above). Back: the BOOT button (SW2) is
pressed from the side through a tab in the lid's back wall (see BOOT_* below);
a light shroud carries the red LED (D9) to the back wall (print the lid in a
translucent material).
"""

import math
import subprocess
import sys
import tempfile
from pathlib import Path

from build123d import (Box, Color, Cone, Cylinder, Polygon, Pos, Rot, export_step,
                       export_stl, extrude, Plane)
from shapely.geometry import Polygon as SPoly, box as sbox
from shapely.ops import unary_union

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent))
from sexpr import parse  # noqa: E402

PCB = HERE.parent / "openebus-adapter-basic.kicad_pcb"

# ------------------------------------------------------------------- parameters
CLR = 0.3          # board edge to inner wall
WALL = 2.0         # wall thickness
TONGUE = 1.0       # inner part of the wall above the joint (base)
GAP = 0.15         # tongue to skirt
FLOOR = 1.6        # base floor
TOP = 1.6          # lid top
PCB_T = 1.6
UNDER = 3.0        # space below the board (J1 and PS1 pins: 2.4 mm)
LEDGE = 0.8        # board rests on this much of its edge
Z_FLOOR = -PCB_T - UNDER          # floor top
Z_BOT = Z_FLOOR - FLOOR           # outside bottom
Z_SKIRT = 1.0      # lid skirt bottom = base full wall top
Z_JOINT = 3.35     # tongue top = lid wall bottom (just above the USB shell)
Z_CEIL = 10.4      # lid ceiling (PS1 top: 10.26)
Z_TOP = Z_CEIL + TOP
FIT = 0.1          # posts and pads stop this far from what they press on
RIDGE_IN = 0.8     # lid ridges: how far they reach onto the board
RIDGE_OUT = 0.4    # ... and past its edge
ROD_D = 3.0        # base rods through the 3.2 mm screw holes (placement only)
ROD_TOP = 1.0      # rod tip above the board, the last 0.4 mm chamfered

# ---------------------------------------------------------------- board data
tree = parse(PCB.read_text())


def items(node, key):
    return [x for x in node if isinstance(x, list) and x and x[0] == key]


def item(node, key):
    r = items(node, key)
    return r[0] if r else None


def xy(n):
    return float(n[1]), float(n[2])


def outline():
    """Board outline from Edge.Cuts (lines and arcs) as a shapely polygon."""
    segs = []
    for g in tree:
        if not (isinstance(g, list) and g and g[0] in ("gr_line", "gr_arc", "gr_rect")):
            continue
        if item(g, "layer")[1] != "Edge.Cuts":
            continue
        if g[0] == "gr_rect":
            (x0, y0), (x1, y1) = xy(item(g, "start")), xy(item(g, "end"))
            return sbox(min(x0, x1), min(y0, y1), max(x0, x1), max(y0, y1))
        s, e = xy(item(g, "start")), xy(item(g, "end"))
        if g[0] == "gr_line":
            segs.append([s, e])
            continue
        m = xy(item(g, "mid"))
        # circle through s, m, e
        ax, ay = s; bx, by = m; cx, cy = e
        d = 2 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by))
        ux = ((ax**2 + ay**2) * (by - cy) + (bx**2 + by**2) * (cy - ay) + (cx**2 + cy**2) * (ay - by)) / d
        uy = ((ax**2 + ay**2) * (cx - bx) + (bx**2 + by**2) * (ax - cx) + (cx**2 + cy**2) * (bx - ax)) / d
        r = math.hypot(ax - ux, ay - uy)
        a0, am, a1 = (math.atan2(p[1] - uy, p[0] - ux) for p in (s, m, e))

        def norm(a):
            return (a - a0) % (2 * math.pi)
        sweep = norm(a1) if norm(am) < norm(a1) else norm(a1) - 2 * math.pi
        n = max(4, int(abs(sweep) / math.radians(10)))
        segs.append([(ux + r * math.cos(a0 + sweep * i / n), uy + r * math.sin(a0 + sweep * i / n))
                     for i in range(n + 1)])
    # chain the segments
    ring = segs.pop(0)
    while segs:
        for i, sg in enumerate(segs):
            if math.dist(sg[0], ring[-1]) < 1e-3:
                ring += sg[1:]; segs.pop(i); break
            if math.dist(sg[-1], ring[-1]) < 1e-3:
                ring += sg[::-1][1:]; segs.pop(i); break
        else:
            raise SystemExit("Edge.Cuts outline is not closed")
    return SPoly(ring)


footprints = {}
for fp in items(tree, "footprint"):
    ref = [p[2] for p in items(fp, "property") if p[1] == "Reference"][0]
    at = item(fp, "at")
    rot = float(at[3]) if len(at) > 3 else 0.0
    footprints[ref] = (float(at[1]), float(at[2]), rot, fp)


def at(ref, dx=0.0, dy=0.0):
    """KiCad position of a point given relative to a footprint (its own axes)."""
    fx, fy, rot, _ = footprints[ref]
    c, s = math.cos(math.radians(rot)), math.sin(math.radians(rot))
    return fx + dx * c + dy * s, fy - dx * s + dy * c


def fbox(ref, x0, y0, x1, y1, z1):
    """Box given in a footprint's own axes, as a KiCad box (x0, y0, x1, y1, z1)."""
    pts = [at(ref, x, y) for x in (x0, x1) for y in (y0, y1)]
    xs, ys = [p[0] for p in pts], [p[1] for p in pts]
    return (min(xs), min(ys), max(xs), max(ys), z1)


def tht_pins():
    out = []
    for ref, (_, _, _, fp) in footprints.items():
        for p in items(fp, "pad"):
            if p[2] in ("thru_hole", "np_thru_hole") and not ref.startswith("H"):
                out.append(at(ref, *xy(item(p, "at"))))
    return out


BOARD = outline()
bx0, by0, bx1, by1 = BOARD.bounds

# Parts that set the enclosure's shape, as KiCad boxes (x0, y0, x1, y1, z top
# above the board), from the 3D models (see --check) where they are installed.
U5_BOX = (126.15, 96.05, 146.15, 114.05, 3.2)    # ESP32 module (antenna over the notch)
J1_BOX = (151.82, 82.7, 162.58, 92.7, 14.0)       # terminal block (wire entry at y min)
USB = fbox("J2", -4.47, -4.25, 4.47, 3.65, 3.25)  # USB-C receptacle, mouth (y min) past the board edge
# PS1 (DNP in the default build, fitted in variant dcdc) is in the 3D models:
# 11.6 x 6.0 mm, 10.26 mm high (lib/ model of the B0505S-1WR3, same package).
LED = at("D9")
SW2 = at("SW2")                                    # BOOT; its actuator top is 2.0 mm high
SW2_TOP = 2.0
HOLES = [at(f"H{i}") for i in range(1, 5)]
NOTCH = sbox(bx0, 90.5, 132.0, 119.6).difference(BOARD)   # antenna cutout of the board

# Cavity: the board, rectangular.
IX0, IX1 = bx0 - CLR, bx1 + CLR
IY0, IY1 = by0 - CLR, by1 + CLR
R_IN = 0.5


# ----------------------------------------------------------- shape helpers
def rrect(x0, y0, x1, y1, r):
    return sbox(x0 + r, y0 + r, x1 - r, y1 - r).buffer(r, quad_segs=8) if r > 0 else sbox(x0, y0, x1, y1)


def ring_at(off, r):
    return rrect(IX0 - off, IY0 - off, IX1 + off, IY1 + off, r)


def prism(shp, z0, z1):
    """Extrude a shapely (multi)polygon in KiCad coordinates from z0 to z1."""
    if shp.is_empty:
        return None
    part = None
    for g in getattr(shp, "geoms", [shp]):
        g = g.simplify(0.005)
        face = Polygon(*[(x, -y) for x, y in list(g.exterior.coords)[:-1]], align=None)
        solid = extrude(Plane.XY.offset(z0) * face, z1 - z0, dir=(0, 0, 1))
        for hole in g.interiors:
            hf = Polygon(*[(x, -y) for x, y in list(hole.coords)[:-1]], align=None)
            solid -= extrude(Plane.XY.offset(z0 - 0.01) * hf, z1 - z0 + 0.02, dir=(0, 0, 1))
        part = solid if part is None else part + solid
    return part


def yz_prism(pts, x0, x1):
    """Extrude a polygon given in (KiCad y, z) along x from x0 to x1."""
    face = Polygon(*[(-y, z) for y, z in pts], align=None)
    return extrude(Plane.YZ.offset(x0) * face, x1 - x0, dir=(1, 0, 0))


def kbox(x0, y0, x1, y1, z0, z1):
    return Pos((x0 + x1) / 2, -(y0 + y1) / 2, (z0 + z1) / 2) * Box(abs(x1 - x0), abs(y1 - y0), z1 - z0)


def kcyl(x, y, d, z0, z1):
    return Pos(x, -y, (z0 + z1) / 2) * Cylinder(d / 2, z1 - z0)


def ycyl(x0, x1, y, z, d):
    """Horizontal cylinder along x (snap bumps and grooves on the front/back)."""
    return Pos((x0 + x1) / 2, -y, z) * Rot(0, 90, 0) * Cylinder(d / 2, x1 - x0)


def xcyl(x, y0, y1, z, d):
    """Horizontal cylinder along y (snap bumps and grooves on the ends)."""
    return Pos(x, -(y0 + y1) / 2, z) * Rot(90, 0, 0) * Cylinder(d / 2, y1 - y0)


OUTER = ring_at(WALL, 2.5)
INNER = ring_at(0, R_IN)
TONGUE_OUT = ring_at(TONGUE, R_IN + TONGUE)
SKIRT_IN = ring_at(TONGUE + GAP, R_IN + TONGUE + GAP)

# BOOT button: a tab in the lid's back wall, hinged at its bottom on a thin web
# at the wall's outer face. An arm from the tab's inner face reaches over SW2;
# pushing the tab inward tilts it about the web and the arm's nub presses SW2
# (bell crank). The tab runs up to the lid's top face, so it starts on the bed
# when the lid is printed upside down, and the arm's top slopes at 45 degrees.
# Below the hinge a solid strip of the lid (where the base's tongue is cut
# away) carries the web. Nub travel to press: BOOT_NUB_GAP + 0.25 mm; the web
# bends about 0.1 rad then (PETG recommended; PLA works for occasional use).
BOOT_W = 5.0                       # tab width
BOOT_SLOT = 0.4                    # slots beside the tab
BOOT_SLOT_IN = 1.6                 # slot between the tab's top and the lid top
BOOT_HINGE_T = 0.8                 # web thickness
Z_STRIP = -1.4                     # strip bottom (below the board top, outside its edge)
Z_HINGE0, Z_HINGE1 = 0.0, 2.6      # web
BOOT_PILLAR = 2.0                  # strip ends that tie it to the lid wall
BOOT_NUB_D, BOOT_NUB_GAP = 1.4, 0.15
BOOT_ARM_W, BOOT_ARM_T = 2.6, 0.8
TX0, TX1 = SW2[0] - BOOT_W / 2, SW2[0] + BOOT_W / 2
WX0, WX1 = TX0 - BOOT_SLOT, TX1 + BOOT_SLOT          # window in the lid wall
SX0, SX1 = WX0 - BOOT_PILLAR, WX1 + BOOT_PILLAR      # strip
Z_ARM = SW2_TOP + BOOT_NUB_GAP + 0.45                # arm underside, above the switch body

# Snap bumps: half-round, 0.35 mm proud of the tongue, in the middle of the
# tongue's height; grooves in the skirt 0.1 mm larger.
Z_SNAP = (Z_SKIRT + Z_JOINT) / 2
SNAP_D, SNAP_SINK = 1.0, 0.15        # bump: diameter, how far its axis sits inside
SNAP_LEN = 6.0
FRONT_SNAPS = [148.5, 166.5]         # x of the bumps on the front (clear of USB and J1)
BACK_SNAPS = [151.0, 163.0]          # clear of the BOOT tab
END_SNAP_Y = (IY0 + IY1) / 2


def snaps(d, extra_len=0.0):
    """Bumps (or, larger, the grooves for them) on the tongue's outer face: the
    axis sits SNAP_SINK inside the face, so a bump stands out d/2 - SNAP_SINK."""
    L = SNAP_LEN + extra_len
    front, back = IY0 - TONGUE + SNAP_SINK, IY1 + TONGUE - SNAP_SINK
    left, right = IX0 - TONGUE + SNAP_SINK, IX1 + TONGUE - SNAP_SINK
    return ([ycyl(x - L / 2, x + L / 2, front, Z_SNAP, d) for x in FRONT_SNAPS]
            + [ycyl(x - L / 2, x + L / 2, back, Z_SNAP, d) for x in BACK_SNAPS]
            + [xcyl(x, END_SNAP_Y - L / 2, END_SNAP_Y + L / 2, Z_SNAP, d) for x in (left, right)])


# Openings in the front wall (y min).
USB_W, USB_Z0, USB_Z1 = (USB[2] - USB[0]) + 0.6, -1.2, Z_JOINT   # receptacle shell
USB_CX = (USB[0] + USB[2]) / 2
PLUG_W, PLUG_H = 12.6, 7.0                                       # plug overmould
PLUG_ZC = USB[4] / 2
J1_CUT = (J1_BOX[0] - 0.3, J1_BOX[3] + 0.3, J1_BOX[2] + 0.3)    # x0, inner y, x1


def front_cuts(z_top):
    yo = IY0 - WALL - 1
    return [
        kbox(USB_CX - USB_W / 2, IY0 + 0.5, USB_CX + USB_W / 2, yo, USB_Z0, USB_Z1),
        kbox(USB_CX - PLUG_W / 2, USB[1] + 0.05, USB_CX + PLUG_W / 2, yo,
             PLUG_ZC - PLUG_H / 2, PLUG_ZC + PLUG_H / 2),
        kbox(J1_CUT[0], J1_CUT[1], J1_CUT[2], yo, 0.0, z_top + 1),
    ]


# ------------------------------------------------------------------- base
def make_base():
    base = prism(OUTER, Z_BOT, Z_SKIRT)
    base += prism(TONGUE_OUT, Z_SKIRT, Z_JOINT)
    base -= prism(INNER, Z_FLOOR, Z_JOINT + 1)
    # ledge under the board's edge (not under the antenna cutout), and locating
    # fill around it up to 0.9 mm below the top surface (the USB shell reaches
    # 0.85 mm below it)
    keep_clear = unary_union([sbox(x - 1.2, y - 1.2, x + 1.2, y + 1.2) for x, y in tht_pins()])
    antenna = NOTCH.buffer(-1.0)
    ledge = INNER.difference(BOARD.buffer(-LEDGE)).difference(keep_clear).difference(antenna)
    base += prism(ledge, Z_FLOOR - 0.01, -PCB_T)
    locate = INNER.difference(BOARD.buffer(CLR - 0.05)).difference(NOTCH.buffer(-0.2))
    base += prism(locate, -PCB_T - 0.01, -0.9)
    # rods through the screw holes: they place the board, the lid holds it down
    for x, y in HOLES:
        base += kcyl(x, y, ROD_D, Z_FLOOR - 0.01, ROD_TOP - 0.4)
        base += Pos(x, -y, ROD_TOP - 0.2) * Cone(ROD_D / 2, ROD_D / 2 - 0.4, 0.4)
    for s in snaps(SNAP_D):
        base += s
    for c in front_cuts(Z_JOINT):
        base -= c
    # room for the lid's strip under the BOOT tab
    base -= kbox(SX0 - GAP, IY1 - 0.01, SX1 + GAP, IY1 + WALL + 1, Z_STRIP - GAP, Z_JOINT + 1)
    return base


# -------------------------------------------------------------------- lid
def ridges(keep_extra):
    """Outline of the lid's hold-down ridges: along the board's edges wherever
    no part is near, reaching RIDGE_IN onto the board and RIDGE_OUT past its
    edge (to the wall). They stop FIT above the board."""
    keep = unary_union([sbox(x0, y0, x1, y1).buffer(0.3, join_style=2)
                        for _, x0, y0, x1, y1, _, z1 in model_boxes() if z1 > 0.05])
    keep = keep.union(keep_extra)
    rim = BOARD.difference(BOARD.buffer(-RIDGE_IN))
    on_board = rim.difference(keep).buffer(-0.25, join_style=2).buffer(0.25, join_style=2)
    r = (on_board.buffer(RIDGE_IN, join_style=2)
         .intersection(BOARD.buffer(RIDGE_OUT).difference(BOARD.buffer(-RIDGE_IN)))
         .intersection(INNER).difference(keep))
    return unary_union([g for g in getattr(r, "geoms", [r]) if g.area >= 1.0])


def boot_tab(lid):
    yi, yo = IY1, IY1 + WALL
    # solid strip below the window, down where the base's tongue is cut away
    lid += kbox(SX0, yi, SX1, yo, Z_STRIP, Z_JOINT + 0.01)
    # window through the wall and the lid top, and the slot inside the tab's top
    lid -= kbox(WX0, yi - 0.01, WX1, yo + 1, Z_HINGE0, Z_TOP + 1)
    lid -= kbox(WX0, yi - BOOT_SLOT_IN, WX1, yi + 0.01, Z_CEIL - 0.01, Z_TOP + 1)
    # tab, web and arm
    lid += kbox(TX0, yi, TX1, yo, Z_HINGE1, Z_TOP)
    lid += kbox(TX0, yo - BOOT_HINGE_T, TX1, yo, Z_HINGE0 - 0.01, Z_HINGE1 + 0.01)
    yt = SW2[1] - BOOT_NUB_D / 2 - 0.3                 # arm tip
    arm = [(yi + 0.01, Z_ARM), (yt, Z_ARM), (yt, Z_ARM + BOOT_ARM_T),
           (yi + 0.01, Z_ARM + BOOT_ARM_T + (yi - yt))]
    lid += yz_prism(arm, SW2[0] - BOOT_ARM_W / 2, SW2[0] + BOOT_ARM_W / 2)
    lid += kcyl(SW2[0], SW2[1], BOOT_NUB_D, SW2_TOP + BOOT_NUB_GAP, Z_ARM + 0.01)
    # finger mark: a shallow dimple on the outside, high on the tab
    lid -= Pos(SW2[0], -(yo + 1.3), Z_CEIL - 2.0) * Rot(90, 0, 0) * Cylinder(1.7, 2.0)
    return lid


def make_lid():
    lid = prism(OUTER, Z_JOINT, Z_TOP)
    lid += prism(OUTER.difference(SKIRT_IN), Z_SKIRT, Z_JOINT)
    lid -= prism(INNER, Z_JOINT - 0.01, Z_CEIL)

    # light shroud over the LED, open towards the back wall; the top above it
    # is thinned to 0.6 mm
    lx, ly = LED
    sx0, sx1 = lx - 1.0, lx + 1.0
    sy0 = ly - 1.0
    w = 0.8
    shroud = rrect(sx0 - w, sy0 - w, sx1 + w, IY1 - 0.05, 0.3).difference(
        sbox(sx0, sy0, sx1, IY1 + 1))
    lid += prism(shroud, 1.4, Z_CEIL + 0.01)
    shroud_channel = sbox(sx0, sy0, sx1, IY1)
    lid -= kbox(sx0, sy0, sx1, IY1, Z_CEIL - 0.01, Z_TOP - 0.6)

    # two posts on the ESP32 shield; nothing near the rod tips
    rods = unary_union([sbox(x, y, x, y).buffer(ROD_D / 2 + 0.5) for x, y in HOLES])
    for x, y in [(142.5, 100.0), (142.5, 110.0)]:
        lid += kcyl(x, y, 2.5, U5_BOX[4] + FIT, Z_CEIL + 0.01)

    # ridges, not where the BOOT arm moves
    boot_keep = sbox(WX0 - 0.5, SW2[1] - 2.5, WX1 + 0.5, IY1)
    lid += prism(ridges(unary_union([shroud_channel, rods, boot_keep])), FIT, Z_CEIL + 0.01)

    # terminal block: open front and top
    lid -= kbox(J1_CUT[0], J1_CUT[1], J1_CUT[2], IY0 - WALL - 1, Z_SKIRT - 1, Z_TOP + 1)
    for c in front_cuts(Z_TOP):
        lid -= c
    for s in snaps(SNAP_D + 0.2, extra_len=0.6):
        lid -= s
    return boot_tab(lid)


# ------------------------------------------------------------------ check
_boxes = None


def model_boxes():
    """(name, x0, y0, x1, y1, z0, z1) of every 3D model, KiCad coordinates,
    z above the board's top surface, from a VRML export of the board (DNP
    parts included)."""
    global _boxes
    if _boxes is not None:
        return _boxes
    import re
    import numpy as np
    with tempfile.TemporaryDirectory() as d:
        subprocess.run(["kicad-cli", "pcb", "export", "vrml", "--units", "mm", "--models-dir", "models",
                        "--models-relative", "-o", f"{d}/b.wrl", str(PCB)], check=True, capture_output=True)
        s = Path(f"{d}/b.wrl").read_text()
        cache, out = {}, []
        cx, cy = (bx0 + bx1) / 2, (by0 + by1) / 2
        pat = (r"Transform \{\s*(rotation ([-\d.e ]+)\n)?\s*translation ([-\d.e ]+)\n\s*scale ([-\d.e ]+)\n"
               r"\s*children \[\s*Inline \{\s*url \"([^\"]+)\"")
        for m in re.finditer(pat, s):
            fn = m.group(5)
            if fn not in cache:
                t = Path(d, fn).read_text()
                cache[fn] = np.vstack([np.array(p.replace(",", " ").split(), float).reshape(-1, 3)
                                       for p in re.findall(r"point\s*\[([^\]]*)\]", t)])
            rot = [float(x) for x in m.group(2).split()] if m.group(2) else [0, 0, 1, 0]
            k = np.array(rot[:3]) / np.linalg.norm(rot[:3])
            K = np.array([[0, -k[2], k[1]], [k[2], 0, -k[0]], [-k[1], k[0], 0]])
            R = np.eye(3) + math.sin(rot[3]) * K + (1 - math.cos(rot[3])) * K @ K
            q = (cache[fn] * np.array(m.group(4).split(), float) @ R.T + np.array(m.group(3).split(), float)) * 2.54
            lo, hi = q.min(0), q.max(0)
            out.append((Path(fn).stem, lo[0] + cx, cy - hi[1], hi[0] + cx, cy - lo[1],
                        lo[2] - PCB_T / 2, hi[2] - PCB_T / 2))
    _boxes = out
    return _boxes


def check(base, lid):
    bad = 0
    # Model boxes are cut off 0.9 mm below the top surface (the USB shell's
    # front reaches that low): below it a box would cover the whole footprint,
    # so the through-hole pins are checked on their own, 2.5 mm long, 1.2 mm wide.
    board = BOARD.difference(unary_union([SPoly([(x + 1.6 * math.cos(a / 8 * math.pi), y + 1.6 * math.sin(a / 8 * math.pi))
                                                 for a in range(16)]) for x, y in HOLES]))
    bodies = [("board", prism(board, -PCB_T + 0.01, -0.01))]
    for name, x0, y0, x1, y1, z0, z1 in model_boxes():
        bodies.append((name, kbox(x0 + 0.02, y0 + 0.02, x1 - 0.02, y1 - 0.02, max(z0, -0.9) + 0.02, z1 - 0.02)))
    bodies += [("pin", kcyl(x, y, 1.2, -PCB_T - 2.5, -PCB_T)) for x, y in tht_pins()]
    for name, body in bodies:
        for pname, part in (("base", base), ("lid", lid)):
            v = (part & body).volume
            if v > 0.01:
                bad += 1
                print(f"  {name} hits the {pname}: {v:.2f} mm3")
    v = (base & lid).volume
    if v > 0.01:
        bad += 1
        print(f"  base and lid overlap: {v:.2f} mm3")
    print("check: no collisions (model bounding boxes)" if not bad else f"check: {bad} collisions")
    return bad


def main():
    base, lid = make_base(), make_lid()
    base.color, lid.color = Color(0.22, 0.23, 0.25), Color(0.92, 0.92, 0.88)
    for name, part in (("base", base), ("lid", lid)):
        export_step(part, HERE / f"openebus-basic-{name}.step")
    export_stl(base, HERE / "openebus-basic-base.stl", tolerance=0.01, angular_tolerance=0.2)
    export_stl(Rot(180, 0, 0) * lid, HERE / "openebus-basic-lid.stl", tolerance=0.01, angular_tolerance=0.2)
    bb = (base + lid).bounding_box()
    print(f"outside: {bb.size.X:.1f} x {bb.size.Y:.1f} x {bb.size.Z:.1f} mm")
    if "--check" in sys.argv:
        sys.exit(1 if check(base, lid) else 0)


if __name__ == "__main__":
    main()
