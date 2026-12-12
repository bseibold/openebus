#!/usr/bin/env python3
"""3D-printable snap-fit enclosure for the plus board.

Run: uv run --with build123d --with shapely python enclosure.py [--check]

Reads the board outline, the footprint positions and (with --check) the 3D
model sizes from ../openebus-adapter-plus.kicad_pcb, so small placement
changes carry over. Writes into this folder:
  openebus-plus-base.step / .stl   the base; the board drops into it
  openebus-plus-lid.step / .stl    the lid; the STL is flipped for printing
The STEP files are in board coordinates: x as in KiCad, y = -y(KiCad),
z = 0 at the board's top surface. --check also lists every part that would
collide with the enclosure.

Base: the board rests on a ledge along its edges. A tongue (the inner part
of the wall) rises above the board, and the lid's skirt slides over it and
snaps onto bumps on its outer face. The lid holds the board down through
ridges along the free stretches of its edges, posts on the ESP32's shield
and on a free spot of the board, its ceiling over PS1, and its front wall
over the USB receptacle.
Front (bottom edge in KiCad): USB-C opening, terminal block (open at the
front and top: the screws are reached from above), light shroud over the
LEDs (print the lid in a translucent material). Two pin holes reach RESET
(SW1) and BOOT (SW2).
"""

import math
import subprocess
import sys
import tempfile
from pathlib import Path

from build123d import (Box, Color, Cylinder, Polygon, Pos, Rot, export_step,
                       export_stl, extrude, Plane)
from shapely.geometry import Polygon as SPoly, box as sbox
from shapely.ops import unary_union

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent.parent))
from sexpr import parse  # noqa: E402

PCB = HERE.parent / "openebus-adapter-plus.kicad_pcb"

# ------------------------------------------------------------------- parameters
CLR = 0.3          # board edge to inner wall
WALL = 2.0         # wall thickness
TONGUE = 1.0       # inner part of the wall above the joint (base)
GAP = 0.15         # tongue to skirt
FLOOR = 1.6        # base floor
TOP = 1.6          # lid top
PCB_T = 1.6
UNDER = 3.0        # space below the board (PS1 pins: 2.4 mm)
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


def tht_pins():
    out = []
    for ref, (_, _, _, fp) in footprints.items():
        for p in items(fp, "pad"):
            if p[2] in ("thru_hole", "np_thru_hole"):
                out.append(at(ref, *xy(item(p, "at"))))
    return out


BOARD = outline()
bx0, by0, bx1, by1 = BOARD.bounds

# Parts that set the enclosure's shape, as KiCad boxes (x0, y0, x1, y1; z top
# above the board). Taken from the 3D models (see --check).
U5_OUT = (142.9, 56.5, 156.1, 73.1, 2.51)      # ESP32 module, antenna past the edge
J1_BOX = (169.36, 71.0, 180.12, 81.0, 14.0)    # terminal block
USB = (133.7, 74.75, 142.64, 82.65, 3.25)      # USB-C receptacle (mouth at y max)
LEDS = [at(r) for r in ("D8", "D10", "D9")]
SW = {"RESET": at("SW1"), "BOOT": at("SW2")}

# Cavity: the board plus the antenna overhang, rectangular.
IX0, IX1 = bx0 - CLR, bx1 + CLR
IY0, IY1 = U5_OUT[1] - 0.5, by1 + CLR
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

# Snap bumps: half-round, 0.35 mm proud of the tongue, in the middle of the
# tongue's height; grooves in the skirt 0.1 mm larger.
Z_SNAP = (Z_SKIRT + Z_JOINT) / 2
SNAP_D, SNAP_SINK = 1.0, 0.15        # bump: diameter, how far its axis sits inside
SNAP_LEN = 6.0
FRONT_SNAPS = [152.0, 163.0]         # x of the bumps on the front (clear of USB and J1)
BACK_SNAPS = [139.0, 174.0]
END_SNAP_Y = (IY0 + IY1) / 2


def snaps(d, extra_len=0.0):
    """Bumps (or, larger, the grooves for them) on the tongue's outer face: the
    axis sits SNAP_SINK inside the face, so a bump stands out d/2 - SNAP_SINK."""
    L = SNAP_LEN + extra_len
    front, back = IY1 + TONGUE - SNAP_SINK, IY0 - TONGUE + SNAP_SINK
    left, right = IX0 - TONGUE + SNAP_SINK, IX1 + TONGUE - SNAP_SINK
    return ([ycyl(x - L / 2, x + L / 2, front, Z_SNAP, d) for x in FRONT_SNAPS]
            + [ycyl(x - L / 2, x + L / 2, back, Z_SNAP, d) for x in BACK_SNAPS]
            + [xcyl(x, END_SNAP_Y - L / 2, END_SNAP_Y + L / 2, Z_SNAP, d) for x in (left, right)])


# Openings in the front wall.
USB_W, USB_Z0, USB_Z1 = (USB[2] - USB[0]) + 0.6, -1.2, Z_JOINT   # receptacle shell
USB_CX = (USB[0] + USB[2]) / 2
PLUG_W, PLUG_H = 12.6, 7.0                                       # plug overmould
PLUG_ZC = USB[4] / 2
J1_CUT = (J1_BOX[0] - 0.3, J1_BOX[1] - 0.3, J1_BOX[2] + 0.3)


def front_cuts(z_top):
    yo = IY1 + WALL + 1
    cuts = [
        kbox(USB_CX - USB_W / 2, IY1 - 0.5, USB_CX + USB_W / 2, yo, USB_Z0, USB_Z1),
        kbox(USB_CX - PLUG_W / 2, USB[3] - 0.05, USB_CX + PLUG_W / 2, yo,
             PLUG_ZC - PLUG_H / 2, PLUG_ZC + PLUG_H / 2),
        kbox(J1_CUT[0], J1_CUT[1], J1_CUT[2], yo, 0.0, z_top + 1),
    ]
    return cuts


# ------------------------------------------------------------------- base
def make_base():
    base = prism(OUTER, Z_BOT, Z_SKIRT)
    base += prism(TONGUE_OUT, Z_SKIRT, Z_JOINT)
    base -= prism(INNER, Z_FLOOR, Z_JOINT + 1)
    # ledge under the board's edge, and locating fill around it up to 0.9 mm
    # below the top surface (the USB shell reaches 0.85 mm below it)
    keep_clear = unary_union([sbox(x - 1.2, y - 1.2, x + 1.2, y + 1.2) for x, y in tht_pins()])
    antenna = sbox(U5_OUT[0] - 0.5, IY0 - 1, U5_OUT[2] + 0.5, by0 + 0.1)
    ledge = INNER.difference(BOARD.buffer(-LEDGE)).difference(keep_clear)
    base += prism(ledge, Z_FLOOR - 0.01, -PCB_T)
    locate = INNER.difference(BOARD.buffer(CLR - 0.05)).difference(antenna)
    base += prism(locate, -PCB_T - 0.01, -0.9)
    for s in snaps(SNAP_D):
        base += s
    for c in front_cuts(Z_JOINT):
        base -= c
    return base


# -------------------------------------------------------------------- lid
def ridges(shroud_channel):
    """Outline of the lid's hold-down ridges: along the board's edges wherever
    no part is near, reaching RIDGE_IN onto the board and RIDGE_OUT past its
    edge (to the wall at the sides and front). They stop FIT above the board."""
    keep = unary_union([sbox(x0, y0, x1, y1).buffer(0.3, join_style=2)
                        for _, x0, y0, x1, y1, _, z1 in model_boxes() if z1 > 0.05])
    keep = keep.union(shroud_channel)
    rim = BOARD.difference(BOARD.buffer(-RIDGE_IN))
    on_board = rim.difference(keep).buffer(-0.25, join_style=2).buffer(0.25, join_style=2)
    r = (on_board.buffer(RIDGE_IN, join_style=2)
         .intersection(BOARD.buffer(RIDGE_OUT).difference(BOARD.buffer(-RIDGE_IN)))
         .intersection(INNER).difference(keep))
    return unary_union([g for g in getattr(r, "geoms", [r]) if g.area >= 1.0])


def make_lid():
    lid = prism(OUTER, Z_JOINT, Z_TOP)
    lid += prism(OUTER.difference(SKIRT_IN), Z_SKIRT, Z_JOINT)
    lid -= prism(INNER, Z_JOINT - 0.01, Z_CEIL)

    # light shroud over the three LEDs, open towards the front wall, with
    # dividers between the LEDs; the top above it is thinned to 0.6 mm
    lx = [p[0] for p in LEDS]
    ly = LEDS[0][1]
    sx0, sx1 = min(lx) - 0.55, max(lx) + 0.4
    sy0 = ly - 1.0
    w = 0.8
    shroud = rrect(sx0 - w, sy0 - w, sx1 + w, IY1 + 0.01, 0.3).difference(
        sbox(sx0, sy0, sx1, IY1 + 1))
    lid += prism(shroud, 1.0, Z_CEIL + 0.01)
    for a, b in zip(lx, lx[1:]):
        xm = (a + b) / 2
        lid += kbox(xm - 0.25, sy0 - 0.01, xm + 0.25, IY1 + 0.01, 0.8, Z_CEIL + 0.01)
    shroud_channel = sbox(sx0, sy0, sx1, IY1)
    lid -= kbox(sx0, sy0, sx1, IY1, Z_CEIL - 0.01, Z_TOP - 0.6)

    # pin holes for RESET and BOOT, with guide tubes down to 0.8 mm above the buttons
    for x, y in SW.values():
        lid += kcyl(x, y, 3.4, 2.0 + 0.8, Z_CEIL + 0.01)
        lid -= kcyl(x, y, 1.8, 2.0 + 0.8 - 0.01, Z_TOP + 1)

    # hold-down posts: two on the ESP32 shield, one on the board
    for x, y in [(146.0, 69.5), (153.0, 69.5)]:
        lid += kcyl(x, y, 2.5, U5_OUT[4] + FIT, Z_CEIL + 0.01)
    lid += kcyl(146.4, 75.9, 2.0, FIT, Z_CEIL + 0.01)

    lid += prism(ridges(shroud_channel), FIT, Z_CEIL + 0.01)

    # terminal block: open front and top
    lid -= kbox(J1_CUT[0], J1_CUT[1], J1_CUT[2], IY1 + WALL + 1, Z_SKIRT - 1, Z_TOP + 1)
    for c in front_cuts(Z_TOP):
        lid -= c
    for s in snaps(SNAP_D + 0.2, extra_len=0.6):
        lid -= s
    return lid


# ------------------------------------------------------------------ check
def model_boxes():
    """(name, x0, y0, x1, y1, z0, z1) of every 3D model, KiCad coordinates,
    z above the board's top surface, from a VRML export of the board."""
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
    return out


def check(base, lid):
    bad = 0
    # Model boxes are cut off 0.9 mm below the top surface (the USB shell's
    # front reaches that low): below it a box would cover the whole footprint,
    # so the through-hole pins are checked on their own, 2.5 mm long, 1.2 mm wide.
    bodies = [("board", prism(BOARD, -PCB_T + 0.01, -0.01))]
    for name, x0, y0, x1, y1, z0, z1 in model_boxes():
        bodies.append((name, kbox(x0 + 0.02, y0 + 0.02, x1 - 0.02, y1 - 0.02, max(z0, -0.9) + 0.02, z1 - 0.02)))
    bodies += [("pin", kcyl(x, y, 1.2, -PCB_T - 2.5, -PCB_T)) for x, y in tht_pins()]
    for name, body in bodies:
        for pname, part in (("base", base), ("lid", lid)):
            v = (part & body).volume
            if v > 0.01:
                bad += 1
                print(f"  {name} hits the {pname}: {v:.2f} mm3")
    print("check: no collisions (model bounding boxes)" if not bad else f"check: {bad} collisions")
    return bad


def main():
    base, lid = make_base(), make_lid()
    base.color, lid.color = Color(0.22, 0.23, 0.25), Color(0.92, 0.92, 0.88)
    for name, part in (("base", base), ("lid", lid)):
        export_step(part, HERE / f"openebus-plus-{name}.step")
    export_stl(base, HERE / "openebus-plus-base.stl", tolerance=0.01, angular_tolerance=0.2)
    export_stl(Rot(180, 0, 0) * lid, HERE / "openebus-plus-lid.stl", tolerance=0.01, angular_tolerance=0.2)
    bb = (base + lid).bounding_box()
    print(f"outside: {bb.size.X:.1f} x {bb.size.Y:.1f} x {bb.size.Z:.1f} mm")
    if "--check" in sys.argv:
        sys.exit(1 if check(base, lid) else 0)


if __name__ == "__main__":
    main()
