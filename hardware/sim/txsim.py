#!/usr/bin/env python3
"""Transient simulation of the eBUS transmitter with the C25/D4 time limit.

Usage: python3 txsim.py VARIANT PATTERN VTO [IBUS_mA]
  VARIANT: basic (optocoupler emitter follower, 4.8 V, R43 2k2 pull-down)
           plus5 (U4B open collector, 4k7 pull-up to 5 V: the plus circuit)
           plus  (isolator output driving C25 directly, push-pull 50 ohm, VDRV
                  volts: 5.0 for the CA-IS2631HA of plus, 3.3 for the rejected
                  first version)
  PATTERN: stuck (drive high from 1 ms on) or zeros (40 back-to-back 0x00
           bytes; the protocol needs at most 17: 16 data bytes + CRC)
  VTO: Q5 threshold (BSS138 makes: 0.5-2.0 V)
Environment: C25 (47n), R25 (1Meg), KP (FET gain; 0.06 = 6 ohm at 4.5 V,
the weakest BSS138 make; 0.5 = strong), D4 (D1N4148 or BAT54).
Needs ngspice and numpy. Example:
  KP=0.06 python3 txsim.py basic zeros 2.0 100
"""
import os
import subprocess
import sys
import tempfile
from pathlib import Path

import numpy as np

variant, pattern, vto = sys.argv[1], sys.argv[2], float(sys.argv[3])
ibus = float(sys.argv[4]) / 1000 if len(sys.argv) > 4 else 0.1
C25 = os.environ.get("C25", "47n"); R25 = os.environ.get("R25", "1Meg"); KP = os.environ.get("KP", ".17"); D4 = os.environ.get("D4", "D1N4148")
work = Path(tempfile.mkdtemp(prefix="txsim-"))
BIT = 1 / 2400

# drive waveform (logic level of EBUS_TX as seen at the isolator output)
if pattern == "stuck":
    edges = [(0, 0), (1e-3, 0), (1e-3 + 1e-6, 1)]
    tstop = 0.4
else:  # zeros: start bit + 8 data bits LOW on the bus = drive high for 9 bits, stop bit drive low
    nbytes = 40
    edges = [(0, 0), (1e-3, 0)]
    t = 1e-3
    for _ in range(nbytes):
        edges += [(t + 1e-6, 1), (t + 9 * BIT, 1), (t + 9 * BIT + 1e-6, 0), (t + 10 * BIT, 0)]
        t += 10 * BIT
    tstop = t + 5e-3
pwl = " ".join(f"{a:.7g} {b}" for a, b in edges)

if variant == "basic":
    drive = f"""* optocoupler: phototransistor emitter follower from +5V_ISO, R43 to GND_ISO
Vctl ctl 0 PWL({pwl})
V5 v5 0 4.8
S1 v5 tx_iso ctl 0 swmod
.model swmod sw(vt=0.5 vh=0.1 ron=100 roff=1e9)
R43 tx_iso 0 2.2k
* the bus side's own constant-current load (9 mA from EBUS+)
Iload ebus_p 0 9m"""
elif variant == "plus5":
    drive = f"""* U4B (LM393) as level shifter: open collector, 4.7k pull-up to +5V_ISO
Vctl ctl 0 PWL({pwl})
V5 v5 0 5.0
Rpu v5 tx_iso 4.7k
S1 tx_iso 0 ctl 0 swmod
.model swmod sw(vt=0.5 vh=0.1 ron=1e9 roff=30)"""
else:
    drive = f"""* isolator output, push-pull, VDRV volts
Vctl ctl 0 PWL({pwl})
Bdrv drv 0 V={os.environ.get("VDRV", "3.3")}*V(ctl)
Rout drv tx_iso 50"""

net = f"""eBUS transmitter time limit ({variant}, {pattern}, Vto={vto})
{drive}
C25 tx_iso tx_ac {C25}
D4 0 tx_ac {D4}
R24 tx_ac tx_gate 1k
R25 tx_gate 0 {R25}
* Q5: 2N7002 (Fairchild VDMOS parameters), threshold swept
M5 tx_z tx_gate 0 Q2N7002
Vid ebus_p zk 0
D7 tx_z zk DZ7V5
* bridge rectifier (two BAV99); bus terminals A/B, GND_ISO is node 0
Da1 ebus_a ebus_p D1N4148
Da2 0 ebus_a D1N4148
Db1 ebus_b ebus_p D1N4148
Db2 0 ebus_b D1N4148
* bus supply: {ibus * 1000:.0f} mA current-limited, clamped at 24 V (A positive)
Ibus ebus_b ebus_a {ibus}
Dcl ebus_a clamp DIDEAL
Vcl clamp ebus_b 24
Rref ebus_b 0 1e6
.model D1N4148 D(Is=2.52n Rs=.568 N=1.752 Cjo=4p M=.4 tt=20n BV=100 IBV=100u)
.model BAT54 D(Is=2e-7 N=1.05 Rs=2 Cjo=10p)
.model DIDEAL D(Is=1e-14 N=0.05)
.model DZ7V5 D(Is=1e-12 Rs=4 BV=7.5 IBV=34m Cjo=100p)
.model Q2N7002 VDMOS(Rg=3 Vto={vto} Rd=0 Rs=.75 Rb=.14 Kp={KP} mtriode=1.25 Cgdmax=80p Cgdmin=12p Cgs=50p Cjo=50p Is=.04p)
.options method=gear reltol=1e-4
.tran 5u {tstop} 0 20u
.control
run
let vbus = v(ebus_a) - v(ebus_b)
let id = -i(Vcl)
wrdata {work}/out.txt v(tx_gate) vbus i(Vid) v(tx_z) v(tx_ac) v(tx_iso)
.endc
.end
"""
(work / "tx.cir").write_text(net)
r = subprocess.run(["ngspice", "-b", str(work / "tx.cir")], capture_output=True, text=True)
if r.returncode:
    print(r.stdout[-2000:], r.stderr[-2000:])
    sys.exit(1)
d = np.loadtxt(work / "out.txt")
t, vg, vbus, idq, vds, vac, viso = d[:, 0], d[:, 1], d[:, 3], d[:, 5], d[:, 7], d[:, 9], d[:, 11]
pq = idq * vds
pz = idq * 7.5  # approx. Zener power (current through D7 = drain current)

if pattern == "stuck":
    on = t > 1.5e-3
    def when(mask):
        idx = np.where(on & mask)[0]
        return t[idx[0]] * 1000 if len(idx) else float("nan")
    # bus LOW: below 12 V; released: above 15 V (spec levels at the terminals)
    print(f"[C25={C25} R25={R25} Kp={KP} D4={D4}] {variant} Vto={vto} Ibus={ibus*1000:.0f}mA | Vgs at 2 ms {np.interp(2e-3, t, vg):.2f} V, "
          f"bus at 2 ms {np.interp(2e-3, t, vbus):.2f} V")
    print(f"  bus leaves LOW (>12 V) at {when(vbus > 12):.1f} ms, reaches HIGH (>15 V) at {when(vbus > 15):.1f} ms, "
          f">23 V at {when(vbus > 23):.1f} ms; Id < 1 mA at {when(idq < 1e-3):.1f} ms")
    late = t > 3e-3
    lin = late & (pq > 0.1)
    span = (t[lin][0] * 1000, t[lin][-1] * 1000) if lin.any() else (float("nan"),) * 2
    print(f"  linear phase (Q5 > 100 mW): {span[0]:.1f}-{span[1]:.1f} ms, peak {pq[late].max()*1000:.0f} mW "
          f"at {t[late][pq[late].argmax()]*1000:.1f} ms (Vds {vds[late][pq[late].argmax()]:.1f} V, "
          f"Id {idq[late][pq[late].argmax()]*1000:.0f} mA, Vgs {vg[late][pq[late].argmax()]:.2f} V), "
          f"energy {np.trapezoid(np.where(late, pq, 0), t)*1000:.1f} mJ")
    for ms in (5, 10, 20, 30, 40, 50, 60, 80, 100, 150):
        print(f"    {ms:4d} ms: Vgs {np.interp(ms/1000, t, vg):.2f} V  Id {np.interp(ms/1000, t, idq)*1000:6.1f} mA  "
              f"Vds {np.interp(ms/1000, t, vds):5.2f} V  bus {np.interp(ms/1000, t, vbus):5.2f} V  "
              f"P(Q5) {np.interp(ms/1000, t, pq)*1000:6.0f} mW")
    print(f"  Q5 peak power {pq.max()*1000:.0f} mW at {t[pq.argmax()]*1000:.1f} ms; "
          f"Q5 energy {np.trapezoid(pq, t)*1000:.2f} mJ, D7 energy {np.trapezoid(pz, t)*1000:.2f} mJ; "
          f"final Vgs {vg[-1]:.2f} V, Id {idq[-1]*1e6:.1f} uA")
else:
    # worst bus voltage during each LOW phase (sample mid-window of every bit 1..8 of each byte)
    worst = []
    for k in range(nbytes):
        t0 = 1e-3 + k * 10 * BIT
        samples = [np.interp(t0 + (b + 0.5) * BIT, t, vbus) for b in range(9)]
        gmin = min(np.interp(t0 + (b + 0.5) * BIT, t, vg) for b in range(9))
        worst.append((max(samples), gmin))
    fail = next((k + 1 for k, (v, g) in enumerate(worst) if v > 12), None)
    print(f"  first byte not pulled LOW (>12 V): {fail}; LOW-bit bus voltage per byte: "
          + " ".join(f"{v:.1f}" for v, g in worst[:20]))
    print(f"[C25={C25} R25={R25} Kp={KP} D4={D4}] {variant} Vto={vto} Ibus={ibus*1000:.0f}mA zeros x{nbytes}: "
          f"highest LOW-bit bus voltage byte 1 {worst[0][0]:.2f} V, byte 10 {worst[9][0]:.2f} V, "
          f"byte 40 {worst[-1][0]:.2f} V; lowest Vgs byte 1 {worst[0][1]:.2f} V, byte 40 {worst[-1][1]:.2f} V")
