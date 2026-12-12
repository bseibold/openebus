"""Generates KiCad 9 schematics from a netlist written in Python.

The result is a sketch: every pin gets a short wire stub with a net label,
parts are grouped by function. See the `gen.py` scripts for the circuits.
"""

import copy
import uuid
from pathlib import Path

from jlcparts import JLC_CORRECTIONS
from sexpr import Sym, dump, find, first, parse

LIB_DIR = Path("/usr/share/kicad/symbols")
PROJECT = None
ROOT_UUID = None
CATALOGUE = None
STABLE_IDS = False


def init(project, catalogue=None, stable_ids=False):
    """Sets the project name (also the file name); call before placing parts.

    `catalogue` maps a part's value to (MPN, LCSC number, tier, package, footprint);
    with a catalogue, every part must be in it.

    `stable_ids`: derive each symbol's UUID from its reference (and unit), so
    adding or removing other parts keeps the board's footprint links (KiCad
    links a footprint to /<root UUID>/<symbol UUID>). Otherwise UUIDs come from
    a running counter and shift when parts are added before them.
    """
    global PROJECT, ROOT_UUID, CATALOGUE, STABLE_IDS
    PROJECT = project
    CATALOGUE = catalogue
    STABLE_IDS = stable_ids
    ROOT_UUID = str(uuid.uuid5(uuid.NAMESPACE_URL, f"{project}/root"))

STUB = 2.54
MATRIX = {0: (1, 0, 0, -1), 90: (0, -1, -1, 0), 180: (-1, 0, 0, 1), 270: (0, 1, 1, 0)}

_counter = 0


def uid():
    global _counter
    _counter += 1
    return str(uuid.uuid5(uuid.NAMESPACE_URL, f"{PROJECT}/{_counter}"))


def S(*items):
    return [Sym(items[0]), *items[1:]]


# ---------------------------------------------------------------- libraries

_libs = {}
lib_symbols = {}


def load_symbol(lib_id):
    """Returns the flattened library symbol, renamed to `lib_id`."""
    if lib_id in lib_symbols:
        return lib_symbols[lib_id]
    lib, name = lib_id.split(":")
    if lib not in _libs:
        tree = parse((LIB_DIR / f"{lib}.kicad_sym").read_text())
        _libs[lib] = {s[1]: s for s in find(tree, "symbol")}
    sym = copy.deepcopy(_libs[lib][name])
    ext = first(sym, "extends")
    if ext:
        base = copy.deepcopy(_libs[lib][ext[1]])
        props = {p[1]: p for p in find(sym, "property")}
        merged = []
        for item in base[2:]:
            if isinstance(item, list) and item[0] == "property" and item[1] in props:
                merged.append(props.pop(item[1]))
            elif isinstance(item, list) and item[0] == "symbol":
                item[1] = name + item[1][len(ext[1]):]
                merged.append(item)
            else:
                merged.append(item)
        merged[0:0] = []
        sym = [Sym("symbol"), name, *merged, *props.values()]
    sym[1] = lib_id
    lib_symbols[lib_id] = sym
    return sym


def custom_symbol(lib_id, left, right, width=25.4):
    """Registers a box symbol. `left`/`right`: [(name, pin numbers)] top to bottom;
    several numbers share one position (all but the first are hidden)."""
    name = lib_id.split(":")[1]
    rows = max(len(left), len(right))
    top, half = (rows + 1) * 1.27, width / 2
    font = S("effects", S("font", S("size", 1.27, 1.27)))
    pins = []
    for side, x, angle in ((left, -half - 2.54, 0), (right, half + 2.54, 180)):
        for i, (pin_name, numbers) in enumerate(side):
            for j, number in enumerate(numbers):
                pin = S("pin", Sym("passive"), Sym("line"), S("at", x, r(top - 2.54 * (i + 1)), angle),
                        S("length", 2.54))
                if j:
                    pin.append(S("hide", Sym("yes")))
                pin += [S("name", pin_name, font), S("number", str(number), font)]
                pins.append(pin)

    def prop(key, val, y, hide=False):
        effects = S("effects", S("font", S("size", 1.27, 1.27)), S("justify", Sym("left")))
        if hide:
            effects.append(S("hide", Sym("yes")))
        return S("property", key, val, S("at", -half, y, 0), effects)

    lib_symbols[lib_id] = S(
        "symbol", lib_id, S("exclude_from_sim", Sym("no")), S("in_bom", Sym("yes")), S("on_board", Sym("yes")),
        prop("Reference", "U", r(top + 1.27)), prop("Value", name, r(-top - 1.27)),
        prop("Footprint", "", 0, hide=True), prop("Datasheet", "~", 0, hide=True),
        S("symbol", f"{name}_0_1",
          S("rectangle", S("start", -half, top), S("end", half, -top),
            S("stroke", S("width", 0.254), S("type", Sym("default"))), S("fill", S("type", Sym("background"))))),
        S("symbol", f"{name}_1_1", *pins),
    )


def lib_pins(sym, unit=1):
    """[(number, x, y, angle)] of one unit, in symbol coordinates."""
    pins = []
    for sub in find(sym, "symbol"):
        if int(sub[1].rsplit("_", 2)[1]) not in (0, unit):
            continue
        for p in find(sub, "pin"):
            at = first(p, "at")
            pins.append((first(p, "number")[1], float(at[1]), float(at[2]), int(at[3])))
    return pins


# ---------------------------------------------------------------- schematic

items = []
netlist = {}  # net -> [(ref, pin)]
refs = set()  # (ref, unit)
bom = {}  # ref -> (value, footprint, catalogue entry)

FONT = S("font", S("size", 1.27, 1.27))


def r(v):
    return round(v, 4)


def snap(v):
    """Snaps to the 1.27 mm connection grid."""
    return r(round(v / 1.27) * 1.27)


def text(x, y, s, size=1.27, bold=False):
    font = S("font", S("size", size, size))
    if bold:
        font.append(S("bold", Sym("yes")))
    items.append(
        S("text", s, S("exclude_from_sim", Sym("no")), S("at", x, y, 0),
          S("effects", font, S("justify", Sym("left"), Sym("bottom"))), S("uuid", uid()))
    )


def box(x1, y1, x2, y2, title):
    items.append(
        S("rectangle", S("start", x1, y1), S("end", x2, y2),
          S("stroke", S("width", 0), S("type", Sym("dash"))),
          S("fill", S("type", Sym("none"))), S("uuid", uid()))
    )
    text(x1 + 1.5, y1 + 4.5, title, size=2.2, bold=True)


def label(net, x, y, dx, dy):
    """Wire stub from (x, y) in direction (dx, dy) with a net label."""
    ex, ey = r(x + dx * STUB), r(y + dy * STUB)
    items.append(
        S("wire", S("pts", S("xy", x, y), S("xy", ex, ey)),
          S("stroke", S("width", 0), S("type", Sym("default"))), S("uuid", uid()))
    )
    angle = {(1, 0): 0, (-1, 0): 180, (0, -1): 90, (0, 1): 270}[(dx, dy)]
    justify = "left" if angle in (0, 90) else "right"
    items.append(
        S("label", net, S("at", ex, ey, angle),
          S("effects", FONT, S("justify", Sym(justify), Sym("bottom"))), S("uuid", uid()))
    )


def part(ref, lib_id, value, x, y, nets, rot=0, fields=None, unit=1, extra=(), key=None):
    """Places a symbol (or one unit of it); `nets` maps pin numbers to net names (missing: NC).
    `extra`: further fields as (name, value, (x, y) or None for hidden); Update PCB from
    Schematic copies them to the footprint. `key`: catalogue entry, when the value is not one
    (e.g. a test pad whose value is its silkscreen label)."""
    assert (ref, unit) not in refs, ref
    refs.add((ref, unit))
    x, y = snap(x), snap(y)
    sym = load_symbol(lib_id)
    x1, y1, x2, y2 = MATRIX[rot]
    pins = lib_pins(sym, unit)
    entry = None
    if CATALOGUE is not None and not ref.startswith("#"):
        key = key or value
        assert key in CATALOGUE, f"{ref}: '{key}' is not in the parts catalogue"
        entry = CATALOGUE[key]
    numbers = {p[0] for p in pins}
    unknown = set(map(str, nets)) - numbers
    assert not unknown, f"{ref}: unknown pins {unknown}"
    nets = {str(k): v for k, v in nets.items()}

    done = {}
    for number, px, py, angle in pins:
        sx, sy = r(x + x1 * px + y1 * py), r(y + x2 * px + y2 * py)
        net = nets.get(number)
        if net:
            netlist.setdefault(net, []).append((ref, number))
        if (sx, sy) in done:
            assert done[(sx, sy)] == net, f"{ref}: stacked pins on different nets"
            continue
        done[(sx, sy)] = net
        if net is None:
            items.append(S("no_connect", S("at", sx, sy), S("uuid", uid())))
            continue
        # outward direction: opposite to the pin's direction towards the body
        ox, oy = {0: (-1, 0), 90: (0, -1), 180: (1, 0), 270: (0, 1)}[angle]
        dx, dy = x1 * ox + y1 * oy, x2 * ox + y2 * oy
        label(net, sx, sy, dx, dy)

    two_pin = len(numbers) == 2
    if two_pin:
        ref_at, val_at, field_rot = (x, r(y - 2.9)), (x, r(y + 3.0)), rot % 180
        justify = None
    else:
        lib_ref = first(find_prop(sym, "Reference"), "at")
        lib_val = first(find_prop(sym, "Value"), "at")
        ref_at = (r(x + float(lib_ref[1])), r(y - float(lib_ref[2])))
        val_at = (r(x + float(lib_val[1])), r(y - float(lib_val[2])))
        field_rot = 0
        justify = "left"
    if fields:
        ref_at = fields.get("ref", ref_at)
        val_at = fields.get("value", val_at)

    def prop(name, val, at, hide=False, small=False):
        effects = S("effects", S("font", S("size", 1.0, 1.0)) if small else FONT)
        if (justify or small) and not hide:
            # on a rotated two-pin part, "right" is what reads as left-aligned
            effects.append(S("justify", Sym("right" if small and two_pin and field_rot else "left")))
        if hide:
            effects.append(S("hide", Sym("yes")))
        return S("property", name, val, S("at", at[0], at[1], field_rot if not hide else 0), effects)

    dnp = bool(entry) and entry[2] == "dnp"  # not populated: DNP, not in the BOM
    pad = bool(entry) and entry[2] == "pad"  # copper only (test pad): no part, not in the BOM
    footprint = (entry and entry[4]) or find_prop(sym, "Footprint")[2]
    if "*" in footprint:  # a filter, not a footprint
        footprint = ""
    node = S(
        "symbol", S("lib_id", lib_id), S("at", x, y, rot), S("unit", unit),
        S("exclude_from_sim", Sym("no")), S("in_bom", Sym("no" if dnp or pad else "yes")), S("on_board", Sym("yes")),
        S("dnp", Sym("yes" if dnp else "no")),
        S("uuid", str(uuid.uuid5(uuid.NAMESPACE_URL, f"{PROJECT}/symbol/{ref}/{unit}")) if STABLE_IDS else uid()),
        prop("Reference", ref, ref_at, hide=ref.startswith("#")),
        prop("Value", value, val_at),
        prop("Footprint", footprint or "", (x, y), hide=True),
        prop("Datasheet", "~", (x, y), hide=True),
    )
    if entry and not dnp and not pad:
        node.append(prop("MPN", entry[0], (x, y), hide=True))
        # order number: right of the reference (two-pin parts) or above reference and value
        lcsc_at = (r(x + 2.6), ref_at[1]) if two_pin else (ref_at[0], r(min(ref_at[1], val_at[1]) - 2.2))
        node.append(prop("LCSC", entry[1], lcsc_at, hide=not entry[1] or unit != 1, small=True))
        rot_offset, pos_offset = JLC_CORRECTIONS.get(footprint, (0, None))
        if rot_offset:
            node.append(prop("FT Rotation Offset", str(rot_offset), (x, y), hide=True))
        if pos_offset:
            node.append(prop("FT Position Offset", pos_offset, (x, y), hide=True))
        bom.setdefault(ref, (value, footprint, entry))
    for name, val, at in extra:
        node.append(prop(name, val, at or (x, y), hide=at is None, small=True))
    for number in sorted(numbers):
        node.append(S("pin", number, S("uuid", uid())))
    node.append(
        S("instances", S("project", PROJECT, S("path", f"/{ROOT_UUID}", S("reference", ref), S("unit", unit))))
    )
    items.append(node)


def find_prop(sym, name):
    for p in find(sym, "property"):
        if p[1] == name:
            return p
    raise KeyError(name)


VERTICAL = {"Device:R", "Device:C", "Device:C_Polarized", "Device:L"}


def stack(x, y, parts, pitch=7.62):
    """Stacks two-pin parts vertically; pin 1 left, pin 2 right. A part may name its
    catalogue entry as a sixth element (see part's `key`)."""
    for i, (ref, lib_id, value, left, right, *key) in enumerate(parts):
        rot = 90 if lib_id in VERTICAL else 0
        part(ref, lib_id, value, x, r(y + i * pitch), {1: left, 2: right}, rot=rot,
             key=key[0] if key else None)


R, C, CP, L = "Device:R", "Device:C", "Device:C_Polarized", "Device:L"


DECOUPLING_NOTE = ("Decoupling capacitors (field Placement: 'at Ux pin n', also on the footprint)\n"
                   "are drawn next to the pin they serve: place each within 2 mm of that pin, its\n"
                   "ground side straight to the ground plane (via next to the pad), the smallest\n"
                   "value closest to the pin. ../check_decoupling.py measures the layout.")
decoupling = []  # (cap ref, supply net, ground net, [(part ref, pin), ...])


def decouple(ref, value, pos, neg, x, y, *serves, key=None):
    """A decoupling capacitor drawn upright next to the part it serves; `serves`
    are (ref, pin) pairs, noted on the sheet and written to <project>.decoupling.csv.
    `key`: catalogue entry, as for part()."""
    by_ref = {}
    for r_, pin in serves:
        by_ref.setdefault(r_, []).append(str(pin))
    note = ", ".join(f"{r_} pin {'/'.join(pins)}" for r_, pins in by_ref.items())
    # one field for both: shown on the sheet, carried to the footprint in pcbnew
    part(ref, C, value, x, y, {1: pos, 2: neg}, key=key,
         extra=[("Placement", f"at {note}", (r(x + 1.6), r(y + 6.2)))])
    decoupling.append((ref, pos, neg, [(r_, str(pin)) for r_, pin in serves]))
D, DS, DZ, LED = "Device:D", "Device:D_Schottky", "Device:D_Zener", "Device:LED"
NFET = "Transistor_FET:BSS138"
PNP, NPN = "Transistor_BJT:BC857", "Transistor_BJT:MMBT3904"  # SOT-23: 1 B, 2 E, 3 C
REF431 = "Reference_Voltage:TL432DBZ"  # CJ431 SOT-23 order (JCET datasheet): 1 REF, 2 K, 3 A
CMP = "Comparator:LM393"  # units 1, 2: comparators; unit 3: supply


def ref_key(ref):
    head = ref.rstrip("0123456789")
    return head, int(ref[len(head):] or 0)


variants = {}  # name -> (refs fitted only in this variant, refs left out in it)


def variant(name, fit=(), omit=()):
    """An assembly variant (KiCad 10 design variant) of the same board.

    `fit`: parts that are DNP in the default build and fitted in this variant;
    `omit`: parts fitted by default and DNP in this variant. Only the DNP flag
    changes per variant: KiCad reads a variant's in_bom inverted in files older
    than version 20260306. Each variant gets its own <project>.<name>.bom.csv.
    """
    variants[name] = (set(fit), set(omit))


def _symbol_ref(node):
    for item in node[1:]:
        if isinstance(item, list) and item and item[0] == "property" and item[1] == "Reference":
            return item[2]


def _apply_variants():
    """Marks option parts DNP in the default build, adds the variant entries."""
    for node in items:
        if not (isinstance(node, list) and node and node[0] == "symbol"):
            continue
        ref = _symbol_ref(node)
        if any(ref in fit for fit, _ in variants.values()):
            for item in node:
                if isinstance(item, list) and item and item[0] == "dnp":
                    item[1] = Sym("yes")
        path = node[-1][1][2]  # (instances (project ... (path ...)))
        for name, (fit, omit) in variants.items():
            if ref in fit or ref in omit:
                path.append(S("variant", S("name", name), S("dnp", Sym("no" if ref in fit else "yes"))))


def write_bom(path, refs_in=None):
    """Bill of materials, one line per part type, in the column layout JLCPCB accepts."""
    groups = {}
    for ref, (value, footprint, entry) in bom.items():
        if refs_in is not None and ref not in refs_in:
            continue
        groups.setdefault((entry[1], entry[0], value if not entry[1] else ""), []).append((ref, value, footprint, entry))
    lines = ["Comment,Designator,Footprint,LCSC,MPN,Package,Tier,Qty"]
    # the same parts for ordering from LCSC (lcsc.com/bom: columns named as
    # its BOM tool maps them; quantities per board)
    shop = ["Quantity,LCSC Part Number,Manufacturer Part Number,Description,Designator"]
    tiers = {}
    csv_line = lambda cells: ",".join('"%s"' % c.replace('"', '""') if "," in c or '"' in c else c for c in cells)
    for group in sorted(groups.values(), key=lambda g: ref_key(min((ref for ref, *_ in g), key=ref_key))):
        designators = sorted((ref for ref, *_ in group), key=ref_key)
        _, value, footprint, (mpn, lcsc, tier, package, _) = group[0]
        cells = [value, ",".join(designators), footprint.split(":")[-1], lcsc, mpn, package, tier, str(len(group))]
        lines.append(csv_line(cells))
        shop.append(csv_line([str(len(group)), lcsc, mpn, f"{value} {package}".strip(), " ".join(designators)]))
        tiers[tier] = tiers.get(tier, 0) + 1
    path.write_text("\n".join(lines) + "\n")
    path.with_name(path.name.removesuffix(".bom.csv") + ".lcsc.csv").write_text("\n".join(shop) + "\n")
    print(f"{path.name}: {len(groups)} part types:", ", ".join(f"{n} {t}" for t, n in sorted(tiers.items())))


def write(out_dir, title, comment):
    """Writes <project>.kicad_sch, .kicad_pro and .nets.txt into `out_dir`."""
    out = Path(out_dir) / f"{PROJECT}.kicad_sch"
    _apply_variants()
    sheet = S(
        "kicad_sch", S("version", 20250114), S("generator", "eeschema"), S("generator_version", "9.0"),
        S("uuid", ROOT_UUID), S("paper", "A3"),
        S("title_block", S("title", title), S("rev", "0.1"), S("comment", 1, comment)),
        [Sym("lib_symbols"), *lib_symbols.values()],
        *items,
        S("sheet_instances", S("path", "/", S("page", "1"))),
        S("embedded_fonts", Sym("no")),
    )
    out.write_text(dump(sheet) + "\n")
    (out.parent / "fp-lib-table").write_text(
        '(fp_lib_table\n  (version 7)\n  (lib (name "openebus_jlc") (type "KiCad") '
        '(uri "${KIPRJMOD}/../lib/openebus_jlc.pretty") (options "") '
        '(descr "footprints from JLCPCB/EasyEDA (easyeda2kicad)"))\n)\n')
    if not out.with_suffix(".kicad_pro").exists():  # keeps the board's design rules
        out.with_suffix(".kicad_pro").write_text(
            '{\n  "meta": {\n    "filename": "%s.kicad_pro",\n    "version": 3\n  }\n}\n' % PROJECT
        )
    lines = []
    for net in sorted(netlist):
        pins = " ".join(f"{ref}.{pin}" for ref, pin in sorted(netlist[net]))
        lines.append(f"{net}: {pins}")
    out.with_suffix(".nets.txt").write_text("\n".join(lines) + "\n")
    if decoupling:
        rows = ["cap,supply,ground,serves"]
        rows += [f"{c},{pos},{neg},{' '.join(f'{r_}.{pin}' for r_, pin in serves)}"
                 for c, pos, neg, serves in decoupling]
        out.with_name(f"{PROJECT}.decoupling.csv").write_text("\n".join(rows) + "\n")
    options = set().union(*(fit for fit, _ in variants.values()))
    write_bom(out.with_suffix(".bom.csv"), set(bom) - options)
    for name, (fit, omit) in variants.items():
        missing = (fit | omit) - {ref for ref, _ in refs}
        assert not missing, f"variant {name}: unknown parts {missing}"
        write_bom(out.with_name(f"{PROJECT}.{name}.bom.csv"), (set(bom) - options | fit) - omit)
    print(f"{out.name}: {len({ref for ref, _ in refs})} parts, {len(netlist)} nets")
    for net, pins in sorted(netlist.items()):
        if len(pins) < 2:
            print(f"warning: net {net} has a single pin {pins}")


# ESP32-C3-MINI-1 (not in KiCad's library). NC pads 4, 7, 9, 10, 15, 17, 24, 25,
# 28, 29, 32-35 have no pin. Pin numbers: datasheet v2.2, table 3-1.
ESP_MINI = "openebus:ESP32-C3-MINI-1"
ESP_MINI_GND = [1, 2, 11, 14, *range(36, 54)]
ESP_MINI_PINS = {"3V3": 3, "EN": 8, "IO0": 12, "IO1": 13, "IO2": 5, "IO3": 6, "IO4": 18, "IO5": 19,
                 "IO6": 20, "IO7": 21, "IO8": 22, "IO9": 23, "IO10": 16, "IO18": 26, "IO19": 27,
                 "RXD0": 30, "TXD0": 31}


def esp_mini(ref, x, y, nets):
    """Places the module; `nets` maps pin names (IO0, EN, ...) to nets, GND is implied."""
    if ESP_MINI not in lib_symbols:
        names = list(ESP_MINI_PINS)
        custom_symbol(ESP_MINI,
                      [(n, [ESP_MINI_PINS[n]]) for n in names[:8]] + [("GND", ESP_MINI_GND)],
                      [(n, [ESP_MINI_PINS[n]]) for n in names[8:]])
    pins = {ESP_MINI_PINS[name]: net for name, net in nets.items()}
    pins.update({n: "GND" for n in ESP_MINI_GND})
    part(ref, ESP_MINI, "ESP32-C3-MINI-1", x, y, pins)


# ESP32-C3-WROOM-02: same pin names and box layout as the MINI-1, its own pin
# numbers (datasheet: 1 3V3, 2 EN, 9 GND, 19 exposed pad GND, 11 RXD0, 12 TXD0).
ESP_WROOM = "openebus:ESP32-C3-WROOM-02"
ESP_WROOM_GND = [9, 19]
ESP_WROOM_PINS = {"3V3": 1, "EN": 2, "IO0": 18, "IO1": 17, "IO2": 16, "IO3": 15, "IO4": 3, "IO5": 4,
                  "IO6": 5, "IO7": 6, "IO8": 7, "IO9": 8, "IO10": 10, "IO18": 13, "IO19": 14,
                  "RXD0": 11, "TXD0": 12}


def esp_wroom(ref, x, y, nets):
    """Places the WROOM-02 module; `nets` maps pin names (IO0, EN, ...) to nets, GND is implied."""
    if ESP_WROOM not in lib_symbols:
        names = list(ESP_WROOM_PINS)
        custom_symbol(ESP_WROOM,
                      [(n, [ESP_WROOM_PINS[n]]) for n in names[:8]] + [("GND", ESP_WROOM_GND)],
                      [(n, [ESP_WROOM_PINS[n]]) for n in names[8:]])
    pins = {ESP_WROOM_PINS[name]: net for name, net in nets.items()}
    pins.update({n: "GND" for n in ESP_WROOM_GND})
    part(ref, ESP_WROOM, "ESP32-C3-WROOM-02", x, y, pins)
