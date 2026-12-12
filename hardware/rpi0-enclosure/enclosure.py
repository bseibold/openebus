#!/usr/bin/env python3
"""3D-printable snap-fit enclosures for the Raspberry Pi Zero boards
(basic-rpi0, plus-rpi0): two bases shared by both, one lid for each board.

Run: uv run --with build123d --with shapely --with numpy python enclosure.py [--check] [--assembly]
     [--explode] [--web]   (--web needs npx: gltf-transform)

Reads the board outlines, footprint positions and 3D model sizes from
../basic-rpi0/ and ../plus-rpi0/. Writes into this folder:
  openebus-rpi0-base.step / .stl        standalone: the board alone
  openebus-rpi0-base-pi.step / .stl     with a Raspberry Pi Zero below it
  openebus-rpi0-plate.step / .stl       mounting plate, for either base
  openebus-plus-rpi0-lid.step / .stl    lids; the STL is flipped for printing
  openebus-basic-rpi0-lid.step / .stl
  openebus-plus-rpi0-assembly.step      --assembly: board, Pi Zero, standoffs,
  openebus-basic-rpi0-assembly.step     Pi base and lid (for viewing)
  openebus-rpi0-base-pi-assembly.step   --assembly: Pi base, Pi Zero and plate
  openebus-plus-rpi0-exploded.step      --explode: exploded view, every part
  openebus-basic-rpi0-exploded.step
  web/*.glb, web/manifest.json          --web: for the viewer web/index.html
The STEP files are in board coordinates: x as in KiCad, y = -y(KiCad),
z = 0 at the board's top surface. --check lists every part (3D model
bounding boxes, the Pi Zero's outline and connectors) that would collide,
for each board in each base with its lid.

Both boards have the same outline, holes, USB-C (left edge), terminal block
(front edge) and Pi socket, so the bases fit both; they differ above the
board, hence the two lids. The tongue (the inner part of the base's wall)
rises above the board and the lid's skirt slides over it and snaps onto bumps
on its outer face. The lid holds the board down through ridges along the free
stretches of its edges and posts on the ESP32's shield and on free spots of
the board; it leaves room for the screw heads on the four holes. Left wall:
USB-C. Front (bottom edge in KiCad): terminal block, open at the front and
top. Light cells over the LEDs (print the lid in a translucent material);
levers in the top for the buttons (plus: RESET and BOOT, basic: BOOT),
labelled.

Both bases: ribs on the inner walls (opposite pairs, two on each long side,
one on each end) centre the board; they press 0.05 mm against its edge.
The Pi base has a second set at the Pi, clear of its port openings.
Standalone base: the board rests on a ledge along its edges and on bosses
under the four holes; below it room for the solder tails of the through-hole
parts only: a board for it is built without the 40-pin socket J3. The board
can be screwed down onto the bosses (M2.5 x 5 self-tapping, or heat-set
inserts with BOSS_HOLE = 3.6); without screws the lid holds it.
Pi base: the Pi Zero (any model with the 65 x 30 mm outline) sits on four
bosses, the board above it on the Pi's header (2.5 mm plus the 8.5 mm socket
J3) and on a ledge along the front wall. Either screwless, or with 11 mm M2.5
standoffs (female-female) between the Pi and the board, M2.5 x 8 from below
through the bosses and the Pi into them; nothing screws the board down, the
lid holds it. Assembly: the Pi first, front first and tilted under the ledge,
then the standoffs and screws, then the board pressed onto the header (a
Pi with the board already on it does not pass the ledge). Openings for mini
HDMI, the two micro USB, the micro SD card and the camera cable; vent slots
in the floor (below the Pi) and in both end walls (between the Pi and the
board).
Mounting plate: either base snaps into its rim (grooves near the base's
bottom); screwed to a wall through two countersunk holes under the base, or
taped. The base stands on pads under its walls, 3 mm above the plate's floor;
the gap is open between the pads on all sides.
"""

import copy
import math
import subprocess
import sys
import tempfile
from pathlib import Path

from build123d import (Align, Box, Color, Cone, Cylinder, FontStyle, Polygon, Pos, Rot, Sphere, Text,
                       export_step,
                       export_stl, extrude, Plane)
from shapely.geometry import Point, Polygon as SPoly, box as sbox
from shapely.ops import unary_union

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from sexpr import parse  # noqa: E402


# What differs between the boards: the module's height, where the lid's posts
# press, the buttons (reference, lever hinge left -1 or right 1), the LEDs
# (a row at the right edge, or single ones).
VARIANTS = {
    "plus-rpi0": dict(
        u5_top=2.51,                                  # ESP32-C6-MINI-1
        u5_posts=[(119.5, 86.5), (126.5, 86.5)],      # on the module's shield
        posts=[(143.0, 83.5), (152.0, 79.5)],         # on free spots of the board
        buttons={"RESET": ("SW1", -1), "BOOT": ("SW2", 1)},
        led_row=("D10", "D9", "D8"), leds=()),
    "basic-rpi0": dict(
        u5_top=3.2,                                   # ESP32-C3-WROOM-02
        u5_posts=[(119.5, 86.5), (126.5, 86.5)],
        posts=[(134.0, 79.0), (145.5, 91.0), (110.5, 82.0)],
        buttons={"BOOT": ("SW2", 1)},
        led_row=(), leds=("D9",)),
}

# ------------------------------------------------------------------- parameters
CLR = 0.3          # board edge to inner wall
WALL = 2.0         # wall thickness
TONGUE = 1.0       # inner part of the wall above the joint (base)
GAP = 0.15         # tongue to skirt
FLOOR = 1.6        # base floor
TOP = 1.6          # lid top
PCB_T = 1.6
LEDGE = 0.8        # standalone: the board rests on this much of its edge
Z_SKIRT = 1.0      # lid skirt bottom = base full wall top
Z_JOINT = 3.35     # tongue top = lid wall bottom (about the USB shell's top)
Z_CEIL = 3.8       # lid ceiling (USB-C shell: 3.25, ESP32: 2.51)
Z_TOP = Z_CEIL + TOP
FIT = 0.1          # posts and ridges stop this far from what they press on
RIDGE_IN = 0.8     # lid ridges: how far they reach onto the board
RIDGE_OUT = 0.4    # ... and past its edge
SCREW_HEAD = 6.0   # room around the holes for M2.5 pan heads (and standoffs)

# standalone: room below the board for the through-hole solder tails (2.5 mm;
# the board has no socket J3 then)
UNDER_S = 3.0
BOSS_D = 5.5       # standalone: bosses under the holes
BOSS_HOLE = 2.2    # M2.5 self-tapping into the plastic; 3.6 for heat-set inserts
BOSS_DEPTH = UNDER_S + FLOOR - 0.6   # hole depth below the board (the floor stays closed)
# centring ribs (both bases): vertical half-cylinders on the inner wall in
# opposite pairs, two on each long side, one on each end (the left end has
# USB-C in its middle, the front the antenna notch), at the board's edge only
# (not at the Pi); they reach RIB_PRESS past the board outline, the wall
# springs; a cone at the top leads the board in
RIB_R = 0.6
RIB_PRESS = 0.05
RIB_LEAD = 0.4
RIB_Z0 = -PCB_T - 1.0
RIBS = [("left", 75.0), ("right", 75.0), ("back", 106.0), ("front", 106.0),
        ("back", 150.0), ("front", 150.0)]   # y (ends) or x (long sides), KiCad
# Pi variant
STANDOFF = 11.0    # board to Pi: Pi header (2.5 mm) + socket (8.5 mm)
# ribs for the Pi, clear of its port openings (front: HDMI to x 120.2, USB
# from 135.6, PWR to 159.8; left end: SD card from y 75.6; right end: camera
# from y 76)
PI_RIBS = [("left", 74.5), ("right", 74.5), ("back", 128.0), ("front", 128.0),
           ("back", 161.0), ("front", 161.0)]
PI_LEDGE_T = 0.8   # front ledge under the board: flat part, then 45 degrees to the wall
PI_T = 1.0         # Pi Zero board thickness
PI_UNDER = 3.0     # below the Pi (header solder tails, test pads)
Z_PI_TOP = -PCB_T - STANDOFF
Z_PI_BOT = Z_PI_TOP - PI_T
Z_BOT_S = -PCB_T - UNDER_S - FLOOR             # standalone base: bottom
Z_BOT_PI = Z_PI_BOT - PI_UNDER - FLOOR          # Pi base: bottom

# mounting plate (fits both bases): screwed to a wall (two countersunk holes
# under the base) or taped; the base snaps into its rim and stands on pads
# under its walls, PLATE_AIR above the plate's floor (open between the pads
# on all sides: air for the Pi base's floor vents)
PLATE_FLOOR = 2.5
PLATE_AIR = 3.0
PLATE_GAP = 0.15    # base wall to rim
PLATE_RIM = 1.6
PLATE_GRIP = 2.5    # rim height above the base's bottom
PLATE_SNAP_Z = 1.0  # snap bumps (rim) and grooves (base) above the base's bottom
PLATE_PAD = 9.0     # corner pads: legs this long (L-shaped), mid pads 6 mm
PLATE_PAD_W = 2.5   # pads reach this far in under the base
PLATE_SCREWS = [(110.5, 85.0), (154.5, 85.0)]
PLATE_SCREW_D, PLATE_HEAD_D = 5.0, 9.4    # 4-4.5 mm countersunk screws (90 degrees), 6 mm wall plugs
PLATE_SNAPS_X = [118.0, 147.0]            # front and back
PLATE_SNAPS_Y = [85.0]                    # ends

# ---------------------------------------------------------------- board data
def items(node, key):
    return [x for x in node if isinstance(x, list) and x and x[0] == key]


def item(node, key):
    r = items(node, key)
    return r[0] if r else None


def xy(n):
    return float(n[1]), float(n[2])


class Board:
    def __init__(self, name):
        self.name = name
        self.pcb = HERE.parent / name / f"openebus-adapter-{name}.kicad_pcb"
        self.tree = parse(self.pcb.read_text())
        self.fp = {}
        for fp in items(self.tree, "footprint"):
            ref = [p[2] for p in items(fp, "property") if p[1] == "Reference"][0]
            a = item(fp, "at")
            self.fp[ref] = (float(a[1]), float(a[2]), float(a[3]) if len(a) > 3 else 0.0, fp)
        self.outline = self._outline()
        self._boxes = None
        self.__dict__.update(VARIANTS[name])

    def at(self, ref, dx=0.0, dy=0.0):
        """KiCad position of a point given relative to a footprint (its own axes)."""
        fx, fy, rot, _ = self.fp[ref]
        c, s = math.cos(math.radians(rot)), math.sin(math.radians(rot))
        return fx + dx * c + dy * s, fy - dx * s + dy * c

    def tht_pins(self, socket=True):
        """The through-hole pads (their pins' solder tails); without the
        socket J3's if not socket."""
        out = []
        for ref, (_, _, _, fp) in self.fp.items():
            for p in items(fp, "pad"):
                if p[2] in ("thru_hole", "np_thru_hole") and not ref.startswith("H") and (socket or ref != "J3"):
                    out.append(self.at(ref, *xy(item(p, "at"))))
        return out

    def _outline(self):
        """Board outline from Edge.Cuts (lines and arcs) as a shapely polygon."""
        segs = []
        for g in self.tree:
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

    def model_boxes(self):
        """(name, x0, y0, x1, y1, z0, z1) of every 3D model, KiCad coordinates,
        z above the board's top surface, from a VRML export of the board."""
        if self._boxes is None:
            self._boxes = vrml_boxes(self.pcb)
        return self._boxes


BOARDS = {n: Board(n) for n in VARIANTS}
_b0 = BOARDS["plus-rpi0"]
for _b in BOARDS.values():   # the bases are shared: same outline and holes
    assert _b.outline.symmetric_difference(_b0.outline).area < 0.01, f"{_b.name}: outline differs"
    for _r in ("H1", "H2", "H3", "H4", "J1", "J2", "J3"):
        assert math.dist(_b.at(_r), _b0.at(_r)) < 0.01, f"{_b.name}: {_r} differs"
BOARD = _b0.outline
bx0, by0, bx1, by1 = BOARD.bounds
HOLES = [_b0.at(r) for r in ("H1", "H2", "H3", "H4")]
# the Pi Zero's own outline: the eBUS board's bounds (65 x 30 mm) with 3 mm
# corners, without the eBUS board's antenna notch
PI_OUTLINE = sbox(bx0, by0, bx1, by1).buffer(-3.0).buffer(3.0, quad_segs=16)
THT_PINS = sorted({(round(x, 3), round(y, 3)) for b in BOARDS.values() for x, y in b.tht_pins()})

# Parts that set the enclosure's shape, as KiCad boxes (x0, y0, x1, y1, z top
# above the board), from the 3D models (see --check).
J1_BOX = (148.26, 89.8, 159.02, 99.8, 14.0)    # terminal block, wires in at y max
USB = (98.76, 80.8, 106.66, 89.74, 3.25)       # USB-C receptacle, mouth at x min
USB_SHELL_Z0 = 0.04  # its shell's bottom at the mouth (its legs reach 0.85 mm
                     # below the board's top surface, inside the board outline)
SW_TOP = 2.0
LEVER_L = 11.0     # lid levers over the buttons: length (hinge to tip)
LEVER_OVER = 2.0   # ... tip past the button's centre
LEVER_W = 5.0
LEVER_T = 1.0      # thickness (the lid top is TOP)
LEVER_SLOT = 0.6
LEVER_PLUNGER = 2.0
LEVER_GAP = 0.2    # plunger to button top, at rest
LABEL_SIZE = 2.5   # engraved labels next to the levers: font size
LABEL_DEPTH = 0.4
LED_WALL = 0.5     # single LEDs: light cell wall

# The antenna notch: the area between the board and the front wall below the
# module; nothing of the base goes there (no ledge under the antenna).
IX0, IX1 = bx0 - CLR, bx1 + CLR
IY0, IY1 = by0 - CLR, by1 + CLR
R_IN = 0.5
NOTCH = sbox(bx0, by0, bx1, IY1 + 1).difference(BOARD).intersection(sbox(bx0 + 4, by0, bx1 - 4, IY1 + 1))

# Raspberry Pi Zero (all models: 65 x 30 mm, holes as the board's). Ports on
# the front edge (KiCad y max), x from the left edge; SD card at the left end,
# camera connector at the right end.
PI_HDMI_X, PI_USB_X, PI_PWR_X = 12.4, 41.4, 54.0
PI_SD_Y = 16.9     # from the front edge
PORT_FIT = 0.4     # Pi socket to the edges of its opening
PI_CAM_Y = 15.0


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
# tongue's height; grooves in the skirt 0.1 mm larger. Clear of the openings.
Z_SNAP = (Z_SKIRT + Z_JOINT) / 2
SNAP_D, SNAP_SINK = 1.0, 0.15
SNAP_LEN = 6.0
FRONT_SNAPS = [116.0, 132.0]       # x, clear of J1
BACK_SNAPS = [118.0, 146.0]
LEFT_SNAPS = [74.5]                # y, clear of USB-C
RIGHT_SNAPS = [88.0]


def snaps(d, extra_len=0.0):
    L = SNAP_LEN + extra_len
    front, back = IY1 + TONGUE - SNAP_SINK, IY0 - TONGUE + SNAP_SINK
    left, right = IX0 - TONGUE + SNAP_SINK, IX1 + TONGUE - SNAP_SINK
    return ([ycyl(x - L / 2, x + L / 2, front, Z_SNAP, d) for x in FRONT_SNAPS]
            + [ycyl(x - L / 2, x + L / 2, back, Z_SNAP, d) for x in BACK_SNAPS]
            + [xcyl(left, y - L / 2, y + L / 2, Z_SNAP, d) for y in LEFT_SNAPS]
            + [xcyl(right, y - L / 2, y + L / 2, Z_SNAP, d) for y in RIGHT_SNAPS])


# Openings at the board: USB-C in the left wall, terminal block at the front.
USB_W, USB_Z0, USB_Z1 = (USB[3] - USB[1]) + 0.6, USB_SHELL_Z0 - 0.3, USB[4] + 0.3   # shell, 0.3 all round
USB_CY = (USB[1] + USB[3]) / 2
PLUG_W, PLUG_H = 12.6, 7.0                                        # plug overmould
PLUG_ZC = USB[4] / 2
J1_FIT = 0.5       # terminal block to the edges of its opening: hand-soldered, it may
                   # sit 0.2 mm off (pins 0.9 x 0.8 mm in 1.3 mm holes) and tilt
J1_CUT = (J1_BOX[0] - J1_FIT, J1_BOX[1] - J1_FIT, J1_BOX[2] + J1_FIT)


def board_cuts(z_top):
    xo = IX0 - WALL - 1
    return [
        kbox(xo, USB_CY - USB_W / 2, IX0 + 0.5, USB_CY + USB_W / 2, USB_Z0, USB_Z1),
        kbox(xo, USB_CY - PLUG_W / 2, USB[0] + 0.05, USB_CY + PLUG_W / 2,
             PLUG_ZC - PLUG_H / 2, PLUG_ZC + PLUG_H / 2),
        kbox(J1_CUT[0], J1_CUT[1], J1_CUT[2], IY1 + WALL + 1, 0.0, z_top + 1),
    ]


def ribs(spots, z0, z1):
    """Centring ribs at spots, from z0 up to z1; the top RIB_LEAD is the lead-in cone."""
    reach = CLR + RIB_PRESS
    out = []
    for side, p in spots:
        x, y = {"left": (IX0 - RIB_R + reach, p), "right": (IX1 + RIB_R - reach, p),
                "back": (p, IY0 - RIB_R + reach), "front": (p, IY1 + RIB_R - reach)}[side]
        out.append(kcyl(x, y, 2 * RIB_R, z0, z1 - RIB_LEAD))
        out.append(Pos(x, -y, z1 - RIB_LEAD / 2) * Cone(RIB_R, RIB_R - reach, RIB_LEAD))
    return out


def shell(z_floor):
    """Base walls and floor from z_floor (floor top) up to the joint."""
    base = prism(OUTER, z_floor - FLOOR, Z_SKIRT)
    base += prism(TONGUE_OUT, Z_SKIRT, Z_JOINT)
    base -= prism(INNER, z_floor, Z_JOINT + 1)
    for s in snaps(SNAP_D):
        base += s
    return base


# ------------------------------------------------------------------- bases
def make_base():
    """Standalone: the board (without the socket J3) rests on a ledge."""
    z_floor = -PCB_T - UNDER_S
    base = shell(z_floor)
    keep_clear = unary_union([sbox(x - 1.2, y - 1.2, x + 1.2, y + 1.2) for x, y in THT_PINS])
    # (grown into the wall: faces coinciding with the wall's make the fuse fail)
    inner = INNER.buffer(0.2, join_style=2)
    ledge = inner.difference(BOARD.buffer(-LEDGE)).difference(keep_clear).difference(NOTCH)
    base += prism(ledge, z_floor - 0.01, -PCB_T)
    # locating fill around the board up to 0.9 mm below its top surface (the
    # USB shell reaches 0.85 mm below it); not in the notch
    locate = inner.difference(BOARD.buffer(CLR - 0.05)).difference(NOTCH.buffer(0.5))
    base += prism(locate, -PCB_T - 0.01, -0.9)
    # bosses under the four holes: the board can be screwed down from above
    # (M2.5 x 5 self-tapping, or M2.5 x 4 into heat-set inserts); without
    # screws they only support it
    for x, y in HOLES:
        base += kcyl(x, y, BOSS_D, z_floor - 0.01, -PCB_T)
        base -= kcyl(x, y, BOSS_HOLE, -PCB_T - BOSS_DEPTH, -PCB_T + 1)
    for r in ribs(RIBS, RIB_Z0, 0.0):
        base += r
    for c in board_cuts(Z_JOINT):
        base -= c
    for g in plate_snaps(Z_BOT_S, SNAP_D + 0.2, 0.6):
        base -= g
    return base


def make_base_pi():
    """The Pi Zero on four bosses, the board on standoffs above it."""
    z_floor = Z_PI_BOT - PI_UNDER
    z_bot = z_floor - FLOOR
    base = shell(z_floor)
    for x, y in HOLES:
        base += kcyl(x, y, 5.5, z_floor - 0.01, Z_PI_BOT)
        base -= kcyl(x, y, 2.8, z_bot - 1, Z_PI_BOT + 1)
        base -= kcyl(x, y, 5.2, z_bot - 1, z_bot + 1.0)          # screw head
    # ledge along the front wall under the board's front edge (none at the
    # antenna notch and the standoffs): without standoffs only the socket J3
    # (at the back) and this carry the board. Top flush with the standoffs.
    # The Pi goes in front first, tilted, below it.
    y0, y1 = by1 - LEDGE, IY1 + 0.2
    zc = -PCB_T - PI_LEDGE_T
    # the notch proper (its outer corners are rounded, 1 mm)
    nx0, _, nx1, _ = NOTCH.intersection(sbox(bx0, by1 - 5, bx1, by1 - 1.5)).bounds
    for xa, xb in ((IX0 - 0.2, nx0 - 1.0), (nx1 + 1.0, IX1 + 0.2)):
        prof = Polygon((-y0, -PCB_T), (-y1, -PCB_T), (-y1, zc - (y1 - y0)), (-y0, zc), align=None)
        ledge = extrude(Plane.YZ.offset(xa) * prof, xb - xa)
        for x, y in HOLES:
            ledge -= kcyl(x, y, 6.4, zc - 3, 0)
        base += ledge
    for r in ribs(RIBS, RIB_Z0, 0.0):
        base += r
    # ribs for the Pi, from the floor, lead-in above its top surface
    for r in ribs(PI_RIBS, z_floor - 0.01, Z_PI_TOP + RIB_LEAD):
        base += r
    for c in board_cuts(Z_JOINT):
        base -= c
    # Pi ports: openings for the sockets (PORT_FIT all round), not for the
    # plugs' overmoulds: the micro USB sockets stick out about 1 mm past the
    # Pi's edge, 1.3 mm from the outer face, and the plugs have about 2 mm of
    # bare shell; mini HDMI (0.2 mm) takes only plugs with 2.1 mm bare shell
    t, yo = Z_PI_TOP, IY1 + WALL + 1
    for xc, hw, h in ((PI_HDMI_X, 5.6, 3.2), (PI_USB_X, 4.0, 2.7), (PI_PWR_X, 4.0, 2.7)):
        base -= kbox(bx0 + xc - hw - PORT_FIT, IY1 - 0.5, bx0 + xc + hw + PORT_FIT, yo,
                     t - 0.3, t + h + PORT_FIT)
    # micro SD (left end: the card, 11 mm wide, on the Pi's top) and camera
    # cable (right end: a flex cable, 11.5 mm wide, leaving its connector low)
    sd_y = by1 - PI_SD_Y
    base -= kbox(IX0 - WALL - 1, sd_y - 6.5, IX0 + 0.5, sd_y + 6.5, t - 0.3, t + 2.0)
    cam_y = by1 - PI_CAM_Y
    base -= kbox(IX1 - 0.5, cam_y - 6.5, IX1 + WALL + 1, cam_y + 6.5, t + 0.2, t + 1.4)
    # vents. The Pi fills the footprint (0.3 mm to the walls): below it the
    # floor slots (over the plate's air gap), between it and the board slots
    # in both end walls (in through the port openings at the front, out at
    # the ends; the back wall is behind the header and J3)
    for i in range(12):
        x = 110.0 + 4.0 * i
        base -= kbox(x - 0.8, 78.5, x + 0.8, 91.5, z_bot - 1, z_floor + 1)
    for i in range(6):
        y = 78.0 + 3.0 * i
        for x0, x1 in ((IX0 - WALL - 1, IX0 + 0.5), (IX1 - 0.5, IX1 + WALL + 1)):
            base -= kbox(x0, y - 0.8, x1, y + 0.8, -9.6, -3.6)
    for g in plate_snaps(z_bot, SNAP_D + 0.2, 0.6):
        base -= g
    return base


def plate_snaps(z_b, d, extra_len):
    """Snap bumps on the plate's rim (d = SNAP_D) or grooves in a base (larger),
    for a base whose bottom is at z_b."""
    L, z = SNAP_LEN + extra_len, z_b + PLATE_SNAP_Z
    o = WALL + PLATE_GAP + SNAP_SINK
    return ([ycyl(x - L / 2, x + L / 2, y, z, d) for x in PLATE_SNAPS_X for y in (IY1 + o, IY0 - o)]
            + [xcyl(x, y - L / 2, y + L / 2, z, d) for y in PLATE_SNAPS_Y for x in (IX0 - o, IX1 + o)])


def make_plate(z_b):
    """The mounting plate, for a base whose bottom is at z_b."""
    po = ring_at(WALL + PLATE_GAP + PLATE_RIM, 2.5 + PLATE_GAP + PLATE_RIM)
    pin = ring_at(WALL + PLATE_GAP, 2.5 + PLATE_GAP)
    ft = z_b - PLATE_AIR
    plate = prism(po, ft - PLATE_FLOOR, ft)
    ox0, oy0, ox1, oy1 = po.bounds
    xm, p = (ox0 + ox1) / 2, PLATE_PAD
    pads = unary_union([sbox(ox0, oy0, ox0 + p, oy0 + p), sbox(ox1 - p, oy0, ox1, oy0 + p),
                        sbox(ox0, oy1 - p, ox0 + p, oy1), sbox(ox1 - p, oy1 - p, ox1, oy1),
                        sbox(xm - 3, oy0, xm + 3, oy1)])
    rim = po.difference(pin)
    plate += prism(rim, ft - 0.01, z_b + PLATE_GRIP)
    plate -= prism(rim.buffer(0.1).difference(pads), ft, z_b)       # air openings
    under = pin.buffer(0.05).difference(OUTER.buffer(-PLATE_PAD_W, join_style=2)).intersection(pads)
    plate += prism(under, ft - 0.01, z_b)
    for b in plate_snaps(z_b, SNAP_D, 0.0):
        plate += b
    h = (PLATE_HEAD_D - PLATE_SCREW_D) / 2
    for x, y in PLATE_SCREWS:
        plate -= kcyl(x, y, PLATE_SCREW_D, ft - PLATE_FLOOR - 1, ft + 1)
        plate -= Pos(x, -y, ft - h / 2 + 0.005) * Cone(PLATE_SCREW_D / 2, PLATE_HEAD_D / 2, h + 0.01)
    return plate


# -------------------------------------------------------------------- lid
def ridges(b, keep_extra):
    """Outline of the lid's hold-down ridges: along the board's edges wherever
    no part is near, reaching RIDGE_IN onto the board and RIDGE_OUT past its
    edge. They stop FIT above the board."""
    boxes = ([m[1:5] for m in b.model_boxes() if m[6] > 0.05]
             + [USB[:4], (J1_CUT[0], J1_CUT[1], J1_CUT[2], J1_BOX[3])])
    keep = unary_union([sbox(*bx).buffer(0.3, join_style=2) for bx in boxes]).union(keep_extra)
    rim = BOARD.difference(BOARD.buffer(-RIDGE_IN))
    on_board = rim.difference(keep).buffer(-0.25, join_style=2).buffer(0.25, join_style=2)
    r = (on_board.buffer(RIDGE_IN, join_style=2)
         .intersection(BOARD.buffer(RIDGE_OUT).difference(BOARD.buffer(-RIDGE_IN)))
         .intersection(INNER).difference(keep))
    return unary_union([g for g in getattr(r, "geoms", [r]) if g.area >= 1.0])


def led_row(lid, b):
    """Light cells over a row of LEDs at the right edge: a wall around them,
    dividers between them; the top above them is thinned to 0.6 mm."""
    leds = [b.at(r) for r in b.led_row]
    ly = sorted(p[1] for p in leds)
    cx0 = min(p[0] for p in leds) - 0.45
    w, div = 0.4, 0.5                       # outer wall, divider
    half = ((ly[1] - ly[0]) - div) / 2      # cells of equal size, centred on the LEDs
    cy0, cy1 = min(ly) - half, max(ly) + half
    cells = sbox(cx0 - w, cy0 - w, IX1 + 0.01, cy1 + w).difference(sbox(cx0, cy0, IX1 + 1, cy1))
    lid += prism(cells, FIT + 0.5, Z_CEIL + 0.01)
    for a, c in zip(ly, ly[1:]):
        ym = (a + c) / 2
        lid += kbox(cx0 - 0.01, ym - div / 2, IX1 + 0.01, ym + div / 2, FIT + 0.5, Z_CEIL + 0.01)
    lid -= kbox(cx0, cy0, IX1, cy1, Z_CEIL - 0.01, Z_TOP - 0.6)
    return lid, sbox(cx0 - w, cy0 - w, IX1, cy1 + w)


def led_cell(lid, b, ref):
    """Light cell over a single LED: a tube from the ceiling down to just above
    the tallest part under its wall; the top above it is thinned to 0.6 mm."""
    x0, y0, x1, y1 = Point(b.at(ref)).buffer(0.01).bounds
    for name, *bx in b.model_boxes():   # the LED's own box: the one around its centre
        if bx[0] < x0 and bx[2] > x1 and bx[1] < y0 and bx[3] > y1 and name.startswith("LED"):
            x0, y0, x1, y1 = bx[:4]
    inner = sbox(x0 - 0.5, y0 - 0.5, x1 + 0.5, y1 + 0.5)
    wall = inner.buffer(LED_WALL, join_style=2).difference(inner)
    under = max([FIT + 0.5] + [m[6] + FIT for m in b.model_boxes()
                               if m[6] > 0.05 and sbox(*m[1:5]).intersects(wall)])
    lid += prism(wall, under, Z_CEIL + 0.01)
    lid -= prism(inner, Z_CEIL - 0.01, Z_TOP - 0.6)
    return lid, inner.buffer(LED_WALL, join_style=2)


def make_lid(b):
    lid = prism(OUTER, Z_JOINT, Z_TOP)
    lid += prism(OUTER.difference(SKIRT_IN), Z_SKIRT, Z_JOINT)
    lid -= prism(INNER, Z_JOINT - 0.01, Z_CEIL)

    keep = []                                # no ridges here
    if b.led_row:
        lid, k = led_row(lid, b)
        keep.append(k)
    for ref in b.leds:
        lid, k = led_cell(lid, b, ref)
        keep.append(k)

    # levers for the buttons: tongues cut free from the top by a U-shaped
    # slot, hinged at their outer end (b.buttons), thinned to LEVER_T from
    # below, with a plunger under the tip that stops LEVER_GAP above the
    # button; a dimple on top marks where to press, the label is engraved
    # behind the lever
    for name, (ref, side) in b.buttons.items():
        x, y = b.at(ref)
        tip, hinge = x - side * LEVER_OVER, x + side * (LEVER_L - LEVER_OVER)
        x0, x1 = min(tip, hinge), max(tip, hinge)
        y0, y1 = y - LEVER_W / 2, y + LEVER_W / 2
        s = LEVER_SLOT
        slot = sbox(x0 - (s if side == 1 else 0), y0 - s, x1 + (s if side == -1 else 0), y1 + s) \
            .difference(sbox(x0, y0, x1, y1))
        lid -= prism(slot, Z_CEIL - 0.01, Z_TOP + 1)
        lid -= kbox(x0 - s, y0 - s, x1 + s, y1 + s, Z_CEIL - 0.01, Z_TOP - LEVER_T)
        lid += kcyl(x, y, LEVER_PLUNGER, SW_TOP + LEVER_GAP, Z_TOP - LEVER_T + 0.01)
        lid -= Pos(x, -y, Z_TOP + 1.2) * Sphere(1.5)
        label = Text(name, LABEL_SIZE, font_style=FontStyle.BOLD, align=(Align.CENTER, Align.CENTER))
        lid -= Pos((x0 + x1) / 2, -(y0 - s - LABEL_SIZE / 2 - 0.8), Z_TOP - LABEL_DEPTH) * \
            extrude(label, LABEL_DEPTH + 1)

    # hold-down posts
    for x, y in b.u5_posts:
        lid += kcyl(x, y, 2.5, b.u5_top + FIT, Z_CEIL + 0.01)
    for x, y in b.posts:
        lid += kcyl(x, y, 2.0, FIT, Z_CEIL + 0.01)

    heads = unary_union([Point(p).buffer(SCREW_HEAD / 2) for p in HOLES])
    lid += prism(ridges(b, unary_union(keep + [heads])), FIT, Z_CEIL + 0.01)

    # terminal block: open front and top
    lid -= kbox(J1_CUT[0], J1_CUT[1], J1_CUT[2], IY1 + WALL + 1, Z_SKIRT - 1, Z_TOP + 1)
    for c in board_cuts(Z_TOP):
        lid -= c
    for s in snaps(SNAP_D + 0.2, extra_len=0.6):
        lid -= s
    return lid


# ------------------------------------------------------------------ check
def vrml_boxes(pcb):
    """(name, x0, y0, x1, y1, z0, z1) of every 3D model in a board."""
    import re
    import numpy as np
    with tempfile.TemporaryDirectory() as d:
        subprocess.run(["kicad-cli", "pcb", "export", "vrml", "--units", "mm", "--models-dir", "models",
                        "--models-relative", "-o", f"{d}/b.wrl", str(pcb)], check=True, capture_output=True)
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


def pi_bodies():
    """The Pi Zero, its connectors (generous boxes) and the standoffs."""
    t, b = Z_PI_TOP, Z_PI_BOT
    x = lambda d: bx0 + d  # noqa: E731
    holes = unary_union([Point(p).buffer(2.75 / 2) for p in HOLES])
    out = [("Pi board", prism(PI_OUTLINE.buffer(-RIB_PRESS - 0.01, join_style=2).difference(holes), b, t))]
    # (less the ribs' press)
    out.append(("Pi mini HDMI", kbox(x(PI_HDMI_X) - 5.6, by1 - 7.5, x(PI_HDMI_X) + 5.6, by1 + 0.2, t, t + 3.2)))
    for n, d in (("USB", PI_USB_X), ("PWR", PI_PWR_X)):
        out.append((f"Pi micro {n}", kbox(x(d) - 4.0, by1 - 5.0, x(d) + 4.0, by1 + 1.0, t, t + 2.7)))
    sd = by1 - PI_SD_Y
    out.append(("Pi SD card", kbox(bx0 - 2.5, sd - 6.0, bx0 + 12.0, sd + 6.0, t, t + 1.4)))
    out.append(("Pi header", kbox(bx0 + 7.0, by0 + 0.9, bx0 + 58.0, by0 + 6.1, t, t + 2.5)))
    for hx, hy in HOLES:
        out.append(("standoff", kcyl(hx, hy, 5.8, t + 0.01, -PCB_T - 0.01)))
    return out


def check(b, parts, pi):
    bad = 0
    # the board less the centring ribs' intended press
    bodies = [("board", prism(BOARD.buffer(-RIB_PRESS - 0.01, join_style=2), -PCB_T + 0.01, -0.01))]
    names = {m[0] for m in b.model_boxes()}
    for want in ("USB", "ESP32", "WJ500V", "PinSocket"):
        if not any(want in n for n in names):
            print(f"  {b.name}: no 3D model with '{want}' found: not checked")
    for name, x0, y0, x1, y1, z0, z1 in b.model_boxes():
        if name.startswith("PinSocket") and not pi:
            continue                  # standalone: not mounted
        # model boxes are cut off 0.9 mm below the top surface (below it a box
        # would cover the whole footprint), except the socket J3 under the
        # board; through-hole pins are checked on their own
        zlo = z0 if name.startswith("PinSocket") else max(z0, -0.9)
        if name.startswith("USB"):    # below the shell only inside the board outline (its legs)
            bodies.append((name, kbox(x0 + 0.02, y0 + 0.02, bx0 + 0.5, y1 - 0.02, USB_SHELL_Z0, z1 - 0.02)))
            x0 = bx0 + 0.5
        bodies.append((name, kbox(x0 + 0.02, y0 + 0.02, x1 - 0.02, y1 - 0.02, zlo + 0.02, z1 - 0.02)))
    bodies += [("pin", kcyl(x, y, 1.2, -PCB_T - 2.5, -PCB_T)) for x, y in b.tht_pins(pi)]
    if pi:
        bodies += pi_bodies()
    for name, body in bodies:
        for pname, part in parts:
            v = (part & body).volume
            if v > 0.01:
                bad += 1
                print(f"  {b.name}: {name} hits the {pname}: {v:.2f} mm3")
    return bad


# Detailed Pi Zero 2 W model for the assemblies (from wiki.geekworm.com; not
# used by --check): y up, board centred on the origin, the ports' edge at +z.
# Placed with its top surface at Z_PI_TOP. Its board is 1.6 mm thick, the
# real one about 1.0 (PI_T): it is replaced by the "Pi board" box with the
# four holes. Only its connectors are used (the rest is hidden). No 40-pin header (the box of pi_bodies stands in); the camera
# connector is drawn open.
PI_STEP = HERE / "raspberry-pi-zero-2-w.step"
PI_STEP_TOP = 0.8          # its board's top surface (y)


def pi_model(connectors_only=True):
    from build123d import Compound, import_step
    m = import_step(PI_STEP)
    loc = Pos((bx0 + bx1) / 2, -(by0 + by1) / 2, Z_PI_TOP - PI_STEP_TOP) * Rot(90, 0, 0)
    parts = []
    for ch in m.children:             # never its board; else all parts or the connectors
        label = ch.label or ""
        if label.startswith("PCB") or (connectors_only and not any(
                k in label for k in ("Port", "SD Card Slot", "FPC Connector"))):
            continue
        c = loc * ch                  # each part on its own: the transforms stay in the parts
        c.label, c.color = ch.label, ch.color
        parts.append(c)
    return Compound(children=parts, label="Raspberry Pi Zero 2 W")


def pi_header():
    """The Pi's 2 x 20 pin header (the model has none): the plastic base
    (2.5 mm) and 40 square pins (0.64 mm) at 2.54 mm pitch, from below the
    board up into the socket of the eBUS board (8.5 mm above the base's
    bottom). Centred 32.5 mm from the Pi's left edge, 3.5 mm from its back."""
    from build123d import Compound
    t, b = Z_PI_TOP, Z_PI_BOT
    cx, cy = bx0 + 32.5, by0 + 3.5
    base = kbox(cx - 25.4, cy - 2.54, cx + 25.4, cy + 2.54, t, t + 2.5)
    pins = [kbox(cx + (i - 9.5) * 2.54 - 0.32, cy + r * 1.27 - 0.32, cx + (i - 9.5) * 2.54 + 0.32,
                 cy + r * 1.27 + 0.32, b - 3.0, t + 8.5) for i in range(20) for r in (-1, 1)]
    base.label, base.color = "Pi header", Color(0.06, 0.06, 0.07)
    pins = Compound(children=pins, label="Pi header pins")
    pins.color = Color(0.85, 0.68, 0.25)
    return [base, pins]


def pi_parts(standoffs, connectors_only=True):
    """The Pi Zero, named and coloured, for the assemblies: the detailed model
    if PI_STEP exists, else the boxes of pi_bodies."""
    colours = {"Pi board": Color(0.1, 0.45, 0.2), "standoff": Color(0.8, 0.65, 0.3)}
    detailed = PI_STEP.exists()
    out, n = ([pi_model(connectors_only)] if detailed else []), 0
    for name, body in pi_bodies():
        if detailed and name not in ("Pi board", "Pi header", "standoff"):
            continue                  # the connectors: in the model
        if detailed and name == "Pi header":
            out += pi_header()        # in place of check()'s box
            continue
        if name == "standoff":
            if not standoffs:
                continue
            n += 1
            name = f"standoff {n}"
        body.label = name
        body.color = colours.get(name.rstrip(" 0123456789"), Color(0.75, 0.75, 0.78))
        out.append(body)
    return out


def base_pi_assembly(base_pi, plate):
    """The Pi base with the Pi Zero and the mounting plate."""
    from build123d import Compound
    parts = []
    for label, part in (("openebus-rpi0-base-pi", base_pi), ("openebus-rpi0-plate", plate)):
        c = copy.copy(part)
        c.label, c.color = label, part.color
        parts.append(c)
    export_step(Compound(children=parts + pi_parts(False), label="openebus-rpi0-base-pi-assembly"),
                HERE / "openebus-rpi0-base-pi-assembly.step")


# Exploded view (--explode and the web viewer): how far each group moves up
# (mm); far enough that none overlaps the next.
EXPLODE = {"plate": -25.0, "base": 0.0, "pi": 22.0, "standoffs": 30.0, "pcb": 42.0, "lid": 62.0}
EXPLODE_S = {"plate": -25.0, "base": 0.0, "pcb": 20.0, "lid": 40.0}     # standalone (web only)


def board_step(b, all_parts):
    """The board from KiCad's STEP export: all 3D models, or (all_parts
    False) the connectors and through-hole parts only (the others are hidden
    under the lid). z = 0 at its top surface."""
    from build123d import import_step
    shown = sorted(r for r, (_, _, _, fp) in b.fp.items()
                   if r.startswith("J") or (item(fp, "attr") or [None, ""])[1] == "through_hole")
    flt = [] if all_parts else ["--component-filter", ",".join(shown)]
    with tempfile.TemporaryDirectory() as d:
        f = Path(d, "b.step")
        subprocess.run(["kicad-cli", "pcb", "export", "step", "--user-origin", "0x0mm", "--subst-models",
                        *flt, "-f", "-o", str(f), str(b.pcb)], check=True, capture_output=True)
        pcb = Pos(0, 0, -PCB_T) * import_step(f)     # KiCad: board bottom at z = 0
    pcb.label = f"openebus-adapter-{b.name}"
    return pcb


def assembly(b, base_pi, lid, plate, explode=False):
    """The board, the Pi Zero and the standoffs in the Pi base with the lid
    and the plate. Exploded: every part of the board and the Pi (they are in
    view), the groups moved apart by EXPLODE."""
    from build123d import Compound
    groups = [("pcb", [board_step(b, explode)])]
    pi = pi_parts(True, connectors_only=not explode)
    groups += [("pi", [p for p in pi if not p.label.startswith("standoff")]),
               ("standoffs", [p for p in pi if p.label.startswith("standoff")])]
    for g, label, part in (("base", "openebus-rpi0-base-pi", base_pi), ("lid", f"openebus-{b.name}-lid", lid),
                           ("plate", "openebus-rpi0-plate", plate)):
        c = copy.copy(part)           # the originals stay free of the assembly
        c.label, c.color = label, part.color
        groups.append((g, [c]))
    parts = []
    for g, members in groups:
        for p in members:
            if explode:
                label, colour = p.label, p.color
                p = Pos(0, 0, EXPLODE[g]) * p
                p.label, p.color = label, colour
            parts.append(p)
    kind = "exploded" if explode else "assembly"
    export_step(Compound(children=parts, label=f"openebus-{b.name}-{kind}"),
                HERE / f"openebus-{b.name}-{kind}.step")


# ------------------------------------------------------------------- web
# The web viewer (web/index.html): one GLB per group, in glTF's frame (metres,
# y up: x as in KiCad, y = z here, z = y(KiCad)), compressed with Draco by
# gltf-transform; web/manifest.json names them and holds EXPLODE.
WEB = HERE / "web"
GLTF_TRANSFORM = ["npx", "--yes", "@gltf-transform/cli@4.5.1"]


def baked(shape, label, colour):
    """A copy with its placement in the geometry: build123d's glTF export
    turns the geometry to y up but not the placement."""
    from build123d import Shape
    from OCP.BRepBuilderAPI import BRepBuilderAPI_Transform
    from OCP.TopLoc import TopLoc_Location
    trsf = shape.wrapped.Location().Transformation()
    out = Shape.cast(BRepBuilderAPI_Transform(shape.wrapped.Located(TopLoc_Location()), trsf, True).Shape())
    out.label, out.color = label, colour
    return out


def leaves(shape):
    """The parts of an assembly, with their placements combined."""
    if not shape.children:
        return [shape]
    out = []
    for ch in shape.children:
        for leaf in leaves(ch):
            moved = shape.location * leaf
            moved.label, moved.color = leaf.label or shape.label, leaf.color or shape.color
            out.append(moved)
    return out


def pbr(path, metal):
    """Sets metalness and roughness in a GLB where a material has none
    (build123d writes none, KiCad none for the parts; glTF then means: all
    metal, which mirrors the viewer's white environment and looks white):
    plastic, or metal where metal(rgb) says so (0..1, linear)."""
    import json
    import struct
    data = path.read_bytes()
    n = struct.unpack("<I", data[12:16])[0]
    doc = json.loads(data[20:20 + n])
    for m in doc.get("materials", []):
        p = m.setdefault("pbrMetallicRoughness", {})
        if "metallicFactor" in p:
            continue
        is_metal = metal(p.get("baseColorFactor", [1, 1, 1, 1])[:3])
        p["metallicFactor"], p["roughnessFactor"] = (1.0, 0.45) if is_metal else (0.0, 0.6)
        c = p.get("baseColorFactor", [1, 1, 1, 1])
        if is_metal and max(c[:3]) - min(c[:3]) < 0.15 * max(c[:3]):
            # the models' silver is nearly white: a darker metal (gold stays)
            p["baseColorFactor"] = [x * 0.45 for x in c[:3]] + c[3:]
    js = json.dumps(doc, separators=(",", ":")).encode()
    js += b" " * (-len(js) % 4)
    rest = data[20 + n:]
    path.write_bytes(data[:8] + struct.pack("<I", 20 + len(js) + len(rest)) + struct.pack("<I", len(js))
                     + data[16:20] + js + rest)


def metallic(rgb):
    """Silver (light grey, not white) and gold or brass (yellow, light,
    not pure yellow)."""
    import colorsys
    h, s, v = colorsys.rgb_to_hsv(*(c ** (1 / 2.2) for c in rgb))   # as seen (sRGB)
    return (s < 0.12 and 0.55 < v < 0.97) or (0.08 < h < 0.17 and 0.3 < s < 0.9 and v > 0.6)


def web(base, base_pi, lids, plate_s, plate):
    import json
    from build123d import Compound, export_gltf
    WEB.mkdir(exist_ok=True)
    raw = Path(tempfile.mkdtemp())
    grey = Color(0.75, 0.75, 0.78)

    def gltf(name, shapes, metal=lambda rgb: False, colour=None):
        parts = [baked(p, p.label or name, colour or p.color or grey) for s in shapes for p in leaves(s)]
        export_gltf(Compound(children=parts, label=name), str(raw / f"{name}.glb"), binary=True,
                    linear_deflection=0.02, angular_deflection=0.2)
        pbr(raw / f"{name}.glb", metal)

    gltf("plate", [plate_s])
    gltf("base", [base])
    gltf("plate-pi", [plate])
    gltf("base-pi", [base_pi])
    pi = pi_parts(True, connectors_only=False)
    gltf("pi", [p for p in pi if not p.label.startswith("standoff")], metallic)
    gltf("standoffs", [p for p in pi if p.label.startswith("standoff")], lambda rgb: True)
    variants = {}
    for b in BOARDS.values():
        # light grey: the lid's near-white shows as white on the page
        gltf(f"lid-{b.name}", [lids[b.name]], colour=Color(0.62, 0.63, 0.65))
        # the board, and for the standalone enclosure without the socket J3
        for glb, only in ((f"pcb-{b.name}.glb", []),
                          (f"pcb-{b.name}-nosocket.glb", ["--component-filter", ",".join(r for r in b.fp if r != "J3")])):
            subprocess.run(["kicad-cli", "pcb", "export", "glb", "--user-origin", "0x0mm", "--subst-models",
                            "--include-tracks", "--include-pads", "--include-zones", "--include-silkscreen",
                            "--include-soldermask", *only, "-f", "-o", str(raw / glb), str(b.pcb)],
                           check=True, capture_output=True)
            # KiCad's ESP module: its shield can pure white
            pbr(raw / glb, lambda rgb: metallic(rgb) or min(rgb) > 0.97)
        variants[b.name] = {"pcb": f"pcb-{b.name}.glb", "lid": f"lid-{b.name}.glb",
                            "kinds": {"standalone": {"pcb": f"pcb-{b.name}-nosocket.glb"}}}
    for f in sorted(raw.glob("*.glb")):
        subprocess.run(GLTF_TRANSFORM + ["optimize", str(f), str(WEB / f.name), "--compress", "draco",
                                         "--simplify", "false", "--texture-compress", "false"],
                       check=True, capture_output=True)
        print(f"  web/{f.name}: {f.stat().st_size / 1e6:.1f} MB -> {(WEB / f.name).stat().st_size / 1e6:.2f} MB")
    manifest = {
        "kinds": {                            # the enclosures: their own parts, how far each moves
            "pi": {"parts": {"plate": "plate-pi.glb", "base": "base-pi.glb", "pi": "pi.glb",
                             "standoffs": "standoffs.glb"},
                   "explode": {g: d / 1000 for g, d in EXPLODE.items()}},       # metres, along y
            "standalone": {"parts": {"plate": "plate.glb", "base": "base.glb"},
                           "explode": {g: d / 1000 for g, d in EXPLODE_S.items()}},
        },
        "variants": variants,                 # the boards: pcb and lid
        "shift": {"pcb": -PCB_T / 1000},      # KiCad's GLB: board bottom at y = 0
        "centre": [(bx0 + bx1) / 2000, 0.0, (by0 + by1) / 2000],
    }
    (WEB / "manifest.json").write_text(json.dumps(manifest, indent=1) + "\n")


def export(part, name, flip=False):
    export_step(part, HERE / f"openebus-{name}.step")
    export_stl(Rot(180, 0, 0) * part if flip else part,
               HERE / f"openebus-{name}.stl", tolerance=0.01, angular_tolerance=0.2)


def main():
    base, base_pi = make_base(), make_base_pi()
    base.color = base_pi.color = Color(0.22, 0.23, 0.25)
    export(base, "rpi0-base")
    export(base_pi, "rpi0-base-pi")
    plate = make_plate(Z_BOT_PI)              # placed under the Pi base
    plate.color = Color(0.22, 0.23, 0.25)
    export(plate, "rpi0-plate")
    bb = plate.bounding_box()
    print(f"plate: {bb.size.X:.1f} x {bb.size.Y:.1f} x {bb.size.Z:.1f} mm, "
          f"adds {PLATE_FLOOR + PLATE_AIR:.1f} mm to the height")
    if "--check" in sys.argv:
        for name, bs, zb in (("standalone base", base, Z_BOT_S), ("Pi base", base_pi, Z_BOT_PI)):
            v = (make_plate(zb) & bs).volume
            if v > 0.01:
                print(f"  plate hits the {name}: {v:.2f} mm3")
    if "--assembly" in sys.argv:
        base_pi_assembly(base_pi, plate)
    bad, lids = 0, {}
    for b in BOARDS.values():
        lid = make_lid(b)
        lid.color = Color(0.92, 0.92, 0.88)
        export(lid, f"{b.name}-lid", flip=True)
        for name, bs in (("standalone", base), ("with Pi", base_pi)):
            bb = (bs + lid).bounding_box()
            print(f"{b.name}, {name}: {bb.size.X:.1f} x {bb.size.Y:.1f} x {bb.size.Z:.1f} mm")
        if "--assembly" in sys.argv:
            assembly(b, base_pi, lid, plate)
        if "--explode" in sys.argv:
            assembly(b, base_pi, lid, plate, explode=True)
        lids[b.name] = lid
        if "--check" in sys.argv:
            bad += check(b, [("base", base), ("lid", lid)], False)
            bad += check(b, [("Pi base", base_pi), ("lid", lid)], True)
    if "--web" in sys.argv:
        plate_s = make_plate(Z_BOT_S)         # under the standalone base
        plate_s.color = plate.color
        web(base, base_pi, lids, plate_s, plate)
    if "--check" in sys.argv:
        print("check: no collisions (model bounding boxes)" if not bad else f"check: {bad} collisions")
        sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
