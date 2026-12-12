#!/usr/bin/env python3
"""DC simulation of the bus-side supply of basic/: current source Q1/Q2
(MMBT5401), sense R1 + R48, base resistor R2, into +5V_ISO held at 5.0 V by
the shunt regulator U8.

Prints the current the source delivers into +5V_ISO and the current it draws
from its feed (EBUS+ in the default build, +12V_ISO in variant dcdc), for a
range of feed voltages, R2 values and current gains (the MMBT5401's hFE at
10 mA: 60 min, 240 max).

The bus side needs, at bus LOW while transmitting (worst case): U8 1 mA
(minimum cathode current), LM393 1 mA, R7/R8 0.25 mA, RX LED 2.9 mA, R47
0.23 mA, TX phototransistor into R43 2.2 mA: about 7.6 mA.

Usage: python3 supplysim.py   (needs ngspice)
"""
import subprocess
import tempfile
from pathlib import Path

NEED_MA = 7.6
FEEDS = [8, 9, 10, 11, 12, 15, 20, 23]   # EBUS+ (terminals minus about 1 V)
R2S = ["100k", "47k", "22k"]
BETAS = [60, 100, 240]


def run(r2, beta):
    work = Path(tempfile.mkdtemp(prefix="supplysim-"))
    net = f"""bus-side current source, R2={r2}, beta={beta}
Vfeed cs_in 0 12
R1 cs_in cs_r 33
R48 cs_r cs_e 33
* MMBT5401 (B, E, C as in the schematic): Q1 senses, Q2 passes
Q1 cs_b cs_e cs_in QP
Q2 v5 cs_b cs_e QP
R2 cs_b 0 {r2}
V5 v5 0 5.0
.model QP PNP(Is=2e-14 Bf={beta} Vaf=100 Ikf=0.3 Br=5 Rb=10 Re=0.5 Rc=1 Cje=20p Cjc=6p)
.dc Vfeed 6 24 0.1
.control
run
wrdata {work}/out.txt -i(Vfeed) i(V5)
.endc
.end
"""
    (work / "s.cir").write_text(net)
    subprocess.run(["ngspice", "-b", str(work / "s.cir")], capture_output=True, check=True)
    rows = []
    for line in (work / "out.txt").read_text().split("\n"):
        f = line.split()
        if len(f) >= 4:
            rows.append((float(f[0]), float(f[1]) * 1000, float(f[3]) * 1000))
    return rows


def at(rows, v):
    return min(rows, key=lambda r: abs(r[0] - v))


print(f"current into +5V_ISO in mA (feed current in brackets); needed at bus LOW: about {NEED_MA} mA")
print(f"{'R2':>5} {'hFE':>4} " + " ".join(f"{v:>11}" for v in [f'{v} V' for v in FEEDS]))
for r2 in R2S:
    for beta in BETAS:
        rows = run(r2, beta)
        cells = []
        for v in FEEDS:
            _, feed, out = at(rows, v)
            mark = "*" if out < NEED_MA else " "
            cells.append(f"{out:4.1f}{mark}({feed:4.1f})")
        print(f"{r2:>5} {beta:>4} " + " ".join(cells))
print("* below the bus side's worst-case need")
