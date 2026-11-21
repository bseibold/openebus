#!/bin/sh
# Regenerates a variant, runs KiCad's rule check, compares the exported netlist
# with the intended one and exports a PDF. Usage: ./check.sh bus-powered
set -e
cd "$(dirname "$0")/$1"
python3 gen.py
sch=$(ls *.kicad_sch)
name=${sch%.kicad_sch}
tmp=$(mktemp -d)
kicad-cli sch erc --severity-all -o "$tmp/erc.rpt" "$sch" >/dev/null 2>&1 || true
# the command line has no symbol library table: ignore that warning class
echo "rule check findings: $(grep -E '^\[' "$tmp/erc.rpt" | grep -vc lib_symbol_issues)"
awk '/^\[/ { show = ($0 !~ /lib_symbol_issues/) } show' "$tmp/erc.rpt"
kicad-cli sch export netlist --format kicadxml -o "$tmp/net.xml" "$sch" >/dev/null 2>&1
python3 - "$tmp/net.xml" "$name.nets.txt" <<'PY'
import sys
import xml.etree.ElementTree as ET

got = {}
for net in ET.parse(sys.argv[1]).getroot().iter("net"):
    pins = sorted((n.get("ref"), n.get("pin")) for n in net.iter("node") if not n.get("ref").startswith("#"))
    got[net.get("name").lstrip("/")] = pins
want = {}
for line in open(sys.argv[2]):
    name, pins = line.strip().split(": ")
    want[name] = sorted(tuple(p.split(".")) for p in pins.split() if not p.startswith("#"))
bad = [k for k in sorted(set(want) | set(got)) if not k.startswith("unconnected") and want.get(k) != got.get(k)]
for k in bad:
    print("DIFF", k, want.get(k), got.get(k))
print(f"netlist: {len(want)} nets compared, {len(bad)} differences")
sys.exit(1 if bad else 0)
PY
kicad-cli sch export pdf -o "$name.pdf" "$sch" >/dev/null 2>&1
rm -rf "$tmp"
echo "$name.pdf written"
