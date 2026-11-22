#!/usr/bin/env bash
# Builds the firmware and uploads it to a running adapter over WiFi.
#
# usage: tools/ota-update.sh <adapter-host-or-ip>
#   CHIP=esp32c3 (default) selects the chip for the image;
#   extra cargo arguments (e.g. board features) can be given in CARGO_ARGS;
#   OPENEBUS_PASSWORD: the adapter's password, once one is set.
set -euo pipefail

host=${1:?usage: $0 <adapter-host-or-ip>}
chip=${CHIP:-esp32c3}

cd "$(dirname "$0")/../firmware"
# shellcheck disable=SC2086
cargo build --release ${CARGO_ARGS:-}
elf=$(ls -t target/*/release/openebus-firmware | head -1)

img=$(mktemp --suffix .bin)
trap 'rm -f "$img"' EXIT
espflash save-image --chip "$chip" "$elf" "$img" >/dev/null

size=$(stat -c %s "$img")
crc=$(python3 -I -c 'import sys, zlib; print(zlib.crc32(open(sys.argv[1], "rb").read()))' "$img")
echo "uploading $elf ($size bytes, crc $crc) to $host"

# The adapter streams PROGRESS:/DONE:/ERROR: lines; show the last one.
auth=()
if [[ -n ${OPENEBUS_PASSWORD:-} ]]; then
  auth=(-u ":$OPENEBUS_PASSWORD")
fi
result=$(curl -sS -N --fail-with-body --max-time 300 "${auth[@]}" \
  -H 'Content-Type: application/octet-stream' \
  --data-binary @"$img" \
  "http://$host/update?size=$size&crc=$crc" | tee /dev/stderr | tail -1)
[[ $result == DONE:* ]]
