#!/usr/bin/env python3
"""Checks the placement of the decoupling capacitors in a board layout.

Usage: python3 check_decoupling.py basic [--max-gap 2] [--max-track 5] [--max-via 1.5]
       python3 check_decoupling.py path/to/board.kicad_pcb

Reads <project>.decoupling.csv (written by gen.py: cap, supply net, ground net,
pins served) and the saved .kicad_pcb (save in KiCad first; the file is only
read). For every capacitor and every pin it serves it reports:

  gap    pad edge to pad edge (bounding boxes), cap supply pad to the pin
  track  length of the shortest copper path along tracks and vias from the cap's
         supply pad to the pin; "zone" if they are only joined through a fill,
         "-" if not connected (yet)
  ground length of the copper path from the cap's ground pad to the nearest via
         on the ground net; "zone d" if a ground fill joins the pad, d being the
         distance to the nearest ground via

and flags caps on the other side of the board than the pin, and a bigger cap
placed closer to a pin than a smaller one serving the same pin. Exit status 1
if any limit is exceeded.
"""
import argparse
import csv
import heapq
import math
import re
import sys
from pathlib import Path


# --- s-expression reader --------------------------------------------------------
def parse(text):
    tokens = re.findall(r'"(?:[^"\\]|\\.)*"|[()]|[^\s()"]+', text)
    stack, cur = [], []
    for tok in tokens:
        if tok == "(":
            stack.append(cur)
            cur = []
        elif tok == ")":
            done, cur = cur, stack.pop()
            cur.append(done)
        else:
            cur.append(tok[1:-1].replace('\\"', '"') if tok.startswith('"') else tok)
    return cur[0]


def child(node, name):
    return next((c for c in node if isinstance(c, list) and c and c[0] == name), None)


def children(node, name):
    return [c for c in node if isinstance(c, list) and c and c[0] == name]


def net_name(node, numbers):
    n = child(node, "net")
    if not n or len(n) < 2:
        return None
    if len(n) >= 3:          # (net 3 "/GND")
        name = n[2]
    else:                    # (net 3) or (net "/GND")
        name = numbers.get(n[1], n[1])
    return name.lstrip("/")  # root-sheet nets carry a leading "/"


# --- board model ----------------------------------------------------------------
class Pad:
    def __init__(self, ref, num, x, y, w, h, rot, layers, net, side):
        self.ref, self.num, self.x, self.y, self.net, self.side = ref, num, x, y, net, side
        a = math.radians(rot)
        hw = abs(w / 2 * math.cos(a)) + abs(h / 2 * math.sin(a))
        hh = abs(w / 2 * math.sin(a)) + abs(h / 2 * math.cos(a))
        self.box = (x - hw, y - hh, x + hw, y + hh)
        cu = [l for l in layers if l.endswith(".Cu")]
        self.layers = {"F.Cu", "B.Cu", "In1.Cu", "In2.Cu"} if any("*" in l for l in cu) else set(cu)

    def contains(self, x, y, tol=0.05):
        x1, y1, x2, y2 = self.box
        return x1 - tol <= x <= x2 + tol and y1 - tol <= y <= y2 + tol

    def gap(self, other):
        a, b = self.box, other.box
        dx = max(0.0, b[0] - a[2], a[0] - b[2])
        dy = max(0.0, b[1] - a[3], a[1] - b[3])
        return math.hypot(dx, dy)


def load_board(path):
    root = parse(Path(path).read_text())
    numbers = {c[1]: c[2] for c in children(root, "net") if len(c) >= 3}
    pads, values = {}, {}
    for fp in children(root, "footprint"):
        ref = next((p[2] for p in children(fp, "property") if p[1] == "Reference"), None)
        val = next((p[2] for p in children(fp, "property") if p[1] == "Value"), "")
        if not ref:
            continue
        values[ref] = val
        at = child(fp, "at")
        fx, fy = float(at[1]), float(at[2])
        frot = float(at[3]) if len(at) > 3 else 0.0
        side = "B" if child(fp, "layer")[1].startswith("B.") else "F"
        t = math.radians(frot)
        for p in children(fp, "pad"):
            pat = child(p, "at")
            px, py = float(pat[1]), float(pat[2])
            prot = float(pat[3]) if len(pat) > 3 else frot
            size = child(p, "size")
            layers = child(p, "layers")[1:] if child(p, "layers") else []
            x = fx + px * math.cos(t) + py * math.sin(t)
            y = fy - px * math.sin(t) + py * math.cos(t)
            pads.setdefault((ref, p[1]), []).append(
                Pad(ref, p[1], x, y, float(size[1]), float(size[2]), prot, layers,
                    net_name(p, numbers), side))
    tracks = []
    for s in children(root, "segment") + children(root, "arc"):
        a, b = child(s, "start"), child(s, "end")
        p0, p1 = (float(a[1]), float(a[2])), (float(b[1]), float(b[2]))
        length = math.dist(p0, p1)
        mid = child(s, "mid")
        if mid:
            length = arc_length(p0, (float(mid[1]), float(mid[2])), p1)
        tracks.append((p0, p1, length, child(s, "layer")[1], net_name(s, numbers)))
    vias = []
    for v in children(root, "via"):
        at = child(v, "at")
        vias.append(((float(at[1]), float(at[2])), list(child(v, "layers")[1:]), net_name(v, numbers)))
    zones = {}
    for z in children(root, "zone"):
        net = net_name(z, numbers) or (child(z, "net_name") or [None, None])[1]
        lay = child(z, "layers") or child(z, "layer")
        for fill in children(z, "filled_polygon"):
            layer = child(fill, "layer")[1]
            pts = [(float(p[1]), float(p[2])) for p in child(fill, "pts") if p[0] == "xy"]
            zones.setdefault(net, []).append((layer, pts))
        if net and lay and net not in zones:
            zones.setdefault(net, [])  # zone without fill: unknown coverage
    return pads, values, tracks, vias, zones


def arc_length(p0, pm, p1):
    ax, ay = p0
    bx, by = pm
    cx, cy = p1
    d = 2 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by))
    if abs(d) < 1e-9:
        return math.dist(p0, p1)
    ux = ((ax**2 + ay**2) * (by - cy) + (bx**2 + by**2) * (cy - ay) + (cx**2 + cy**2) * (ay - by)) / d
    uy = ((ax**2 + ay**2) * (cx - bx) + (bx**2 + by**2) * (ax - cx) + (cx**2 + cy**2) * (bx - ax)) / d
    r = math.dist((ux, uy), p0)
    chord = math.dist(p0, p1)
    ang = 2 * math.asin(min(1.0, chord / (2 * r)))
    # the arc passes through pm: take the long way if pm is on the far side
    if math.dist(pm, ((ax + cx) / 2, (ay + cy) / 2)) > r:
        ang = 2 * math.pi - ang
    return r * ang


def in_polygon(x, y, pts):
    inside = False
    for (x1, y1), (x2, y2) in zip(pts, pts[1:] + pts[:1]):
        if (y1 > y) != (y2 > y) and x < x1 + (y - y1) * (x2 - x1) / (y2 - y1):
            inside = not inside
    return inside


# --- copper graph of one net: tracks, vias, pads ----------------------------------
def net_graph(net, pads, tracks, vias):
    graph = {}

    def edge(a, b, w):
        graph.setdefault(a, []).append((b, w))
        graph.setdefault(b, []).append((a, w))

    def key(layer, p):
        return (layer, round(p[0], 3), round(p[1], 3))

    segs = [t for t in tracks if t[4] == net]
    net_vias = [v for v in vias if v[2] == net]
    net_pads = [p for ps in pads.values() for p in ps if p.net == net]
    points = {}
    for p0, p1, length, layer, _ in segs:
        edge(key(layer, p0), key(layer, p1), length)
        points.setdefault(layer, []).extend([p0, p1])
    # T-junctions: an endpoint lying on another segment's interior
    for p0, p1, length, layer, _ in segs:
        for q in points.get(layer, []):
            if q in (p0, p1):
                continue
            d0, d1 = math.dist(p0, q), math.dist(q, p1)
            if abs(d0 + d1 - math.dist(p0, p1)) < 1e-3:
                edge(key(layer, p0), key(layer, q), d0)
                edge(key(layer, q), key(layer, p1), d1)
    layers = {t[3] for t in segs} | {"F.Cu", "B.Cu"}
    for i, (pos, _, _) in enumerate(net_vias):
        for layer in layers:
            edge(("via", i), key(layer, pos), 0.0)
        for layer in layers:   # a track ending inside the via's annulus
            for q in points.get(layer, []):
                if 0 < math.dist(q, pos) < 0.3:
                    edge(key(layer, q), key(layer, pos), math.dist(q, pos))
    for pad in net_pads:
        node = ("pad", pad.ref, pad.num)
        graph.setdefault(node, [])
        for layer in pad.layers:
            for q in points.get(layer, []):
                if pad.contains(*q):
                    edge(node, key(layer, q), math.dist(q, (pad.x, pad.y)))
            for i, (pos, _, _) in enumerate(net_vias):  # via in pad
                if pad.contains(*pos):
                    edge(node, ("via", i), math.dist(pos, (pad.x, pad.y)))
    return graph


def shortest(graph, start, goal):
    """Length of the shortest path from `start` to a node for which goal(node) is true."""
    best, queue = {start: 0.0}, [(0.0, start)]
    while queue:
        d, n = heapq.heappop(queue)
        if d > best.get(n, math.inf):
            continue
        if n != start and goal(n):
            return d, n
        for m, w in graph.get(n, []):
            if d + w < best.get(m, math.inf):
                best[m] = d + w
                heapq.heappush(queue, (d + w, m))
    return None, None


def touches_zone(pad, zones, net, reach=0.6):
    """True if a fill of `net` reaches the pad: fills leave a hole around a pad
    and join it through thermal spokes, so look for fill vertices next to it."""
    x1, y1, x2, y2 = pad.box
    return any(layer in pad.layers and any(x1 - reach <= x <= x2 + reach and y1 - reach <= y <= y2 + reach
                                           for x, y in pts)
               for layer, pts in zones.get(net, []))


def farads(value):
    m = re.match(r"\s*([\d.]+)\s*([pnuµm]?)", value)
    if not m:
        return math.nan
    return float(m.group(1)) * {"p": 1e-12, "n": 1e-9, "u": 1e-6, "µ": 1e-6, "m": 1e-3, "": 1}[m.group(2)]


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("board", help="variant folder (basic, plus) or .kicad_pcb file")
    ap.add_argument("--max-gap", type=float, default=2.0, help="pad edge to pad edge, mm (2)")
    ap.add_argument("--max-track", type=float, default=5.0, help="supply track length, mm (5)")
    ap.add_argument("--max-via", type=float, default=1.5, help="ground pad to ground via, mm (1.5)")
    args = ap.parse_args()
    path = Path(args.board)
    if path.is_dir():
        path = next(path.glob("*.kicad_pcb"))
    listing = path.with_name(path.stem + ".decoupling.csv")
    if not listing.exists():
        sys.exit(f"{listing} not found: run gen.py first")
    pads, values, tracks, vias, zones = load_board(path)

    def pad(ref, num, net=None):
        found = pads.get((ref, num), [])
        if net:
            found = [p for p in found if p.net == net] or found
        return found

    graphs = {}

    def graph(net):
        if net not in graphs:
            graphs[net] = net_graph(net, pads, tracks, vias)
        return graphs[net]

    print(f"{path.name}: limits gap {args.max_gap} mm, track {args.max_track} mm, ground via {args.max_via} mm")
    print(f"{'cap':5} {'value':8} {'serves':8} {'gap':>7} {'track':>8} {'ground':>10}  notes")
    bad, per_pin = 0, {}
    for row in csv.DictReader(listing.open()):
        cap, supply, ground = row["cap"], row["supply"], row["ground"]
        cap_pads = [p for ps in (pads.get((cap, n), []) for n in ("1", "2")) for p in ps]
        if not cap_pads:
            print(f"{cap:5} {'':8} {'':8} {'':>7} {'':>8} {'':>10}  not on the board (update PCB from schematic)")
            continue
        sp = next((p for p in cap_pads if p.net == supply), None)
        gp = next((p for p in cap_pads if p.net == ground), None)
        if not sp or not gp:
            print(f"{cap:5} {values.get(cap, ''):8} {'':8} {'':>7} {'':>8} {'':>10}  "
                  f"pads not on {supply}/{ground} (update PCB from schematic)")
            bad += 1
            continue
        # ground side: path to the nearest ground via, or a fill
        gd, _ = shortest(graph(ground), ("pad", gp.ref, gp.num), lambda n: n[0] == "via")
        if touches_zone(gp, zones, ground):
            # joined through the fill: the via next to the pad is what counts
            near = min((math.dist(v[0], (gp.x, gp.y)) for v in vias if v[2] == ground), default=None)
            if gd is not None and (near is None or gd < near):
                near = gd
            gtxt = f"zone {near:.2f}" if near is not None else "zone"
            gok = near is not None and near <= args.max_via
        elif gd is not None:
            gtxt, gok = f"{gd:.2f}", gd <= args.max_via
        else:
            gtxt, gok = "-", False
        for target in row["serves"].split():
            ref, num = target.split(".")
            tps = pad(ref, num, supply)
            notes = []
            if not tps:
                print(f"{cap:5} {values.get(cap, ''):8} {target:8} {'':>7} {'':>8} {gtxt:>10}  {ref} not on the board")
                continue
            tp = min(tps, key=lambda p: sp.gap(p))
            gap = sp.gap(tp)
            d, _ = shortest(graph(supply), ("pad", sp.ref, sp.num), lambda n: n == ("pad", tp.ref, tp.num))
            if d is not None:
                ttxt, tok = f"{d:.2f}", d <= args.max_track
            elif touches_zone(sp, zones, supply) and touches_zone(tp, zones, supply):
                ttxt, tok = "zone", True
                notes.append("joined through a fill only")
            else:
                ttxt, tok = "-", False
                notes.append("not connected")
            if sp.side != tp.side:
                notes.append(f"cap on {sp.side}, {ref} on {tp.side}")
            if gap > args.max_gap:
                notes.append(f"gap > {args.max_gap}")
            if d is not None and not tok:
                notes.append(f"track > {args.max_track}")
            if not gok:
                notes.append("no ground via" if gtxt == "-" else f"ground via > {args.max_via}")
            ok = gap <= args.max_gap and tok and gok
            bad += not ok
            per_pin.setdefault(target, []).append((farads(values.get(cap, "")), gap, cap))
            print(f"{cap:5} {values.get(cap, ''):8} {target:8} {gap:7.2f} {ttxt:>8} {gtxt:>10}  "
                  f"{'ok' if ok else 'CHECK'}{': ' + '; '.join(notes) if notes else ''}")
    for target, caps in sorted(per_pin.items()):
        caps.sort()
        for (v1, g1, c1), (v2, g2, c2) in zip(caps, caps[1:]):
            if v1 < v2 and g1 > g2 + 0.1:
                print(f"note: {target}: {c1} (smaller) is farther from the pin than {c2}")
    print(f"{bad} placement(s) to check" if bad else "all decoupling placements within limits")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
