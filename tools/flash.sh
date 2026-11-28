#!/usr/bin/env bash
# Flashes the firmware over USB as a signed image (the cargo runner of firmware/).
#
# usage: tools/flash.sh [<firmware-elf>]     (without an ELF: builds the release firmware)
#   SIGNING_KEY=<file.key>  key to sign with (default firmware/keys/test.key);
#   CHIP=esp32c3 (default)  chip for the image;
#   NO_MONITOR=1            do not show the log afterwards;
#   SAVE_MERGED=<file>      also keep the signed merged image;
#   DRY_RUN=1               build and sign, print the flash commands instead of running them;
#   extra cargo arguments (e.g. board features) can be given in CARGO_ARGS;
#   OPENEBUS_CLI=<binary>   use this `openebus` binary instead of `cargo run -p openebus-cli`;
#   ESPFLASH_PORT etc. are passed on to espflash.
#
# Writes bootloader and partition table (0x0..0x9000) and the signed app into
# ota_0 (0x10000..); NVS (0x9000, the saved WiFi setup) is kept. Erases
# otadata, so the bootloader starts ota_0 even if an OTA update had switched
# to ota_1.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
chip=${CHIP:-esp32c3}
key=${SIGNING_KEY:-$root/firmware/keys/test.key}

elf=${1:-}
if [[ -z $elf ]]; then
  # shellcheck disable=SC2086
  (cd "$root/firmware" && cargo build --release ${CARGO_ARGS:-})
  elf=$(ls -t "$root"/firmware/target/*/release/openebus-firmware | head -1)
fi
elf=$(realpath "$elf")

openebus() {
  if [[ -n ${OPENEBUS_CLI:-} ]]; then
    "$OPENEBUS_CLI" "$@"
  else
    (cd "$root" && cargo run -q -p openebus-cli -- "$@")
  fi
}
run() {
  if [[ -n ${DRY_RUN:-} ]]; then echo "[dry run] $*"; else "$@"; fi
}

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
merged=$tmp/merged.bin

cd "$root/firmware"
espflash save-image --chip "$chip" --merge --skip-padding \
  --partition-table partitions.csv "$elf" "$merged" >/dev/null
openebus image sign --key "$key" "$merged" >/dev/null
openebus image verify --trust "${key%.key}.pub" "$merged" >&2 \
  || echo "warning: this firmware does not trust ${key##*/}" >&2

# bootloader + partition table | (NVS, kept) | signed app
head -c $((0x9000)) "$merged" >"$tmp/boot.bin"
tail -c +$((0x10000 + 1)) "$merged" >"$tmp/app.bin"
[[ -z ${SAVE_MERGED:-} ]] || cp "$merged" "$SAVE_MERGED"

run espflash write-bin --chip "$chip" --after no-reset 0x0 "$tmp/boot.bin"
run espflash write-bin --chip "$chip" --after no-reset 0x10000 "$tmp/app.bin"
run espflash erase-parts --chip "$chip" --partition-table partitions.csv otadata
if [[ -z ${NO_MONITOR:-} ]]; then
  run espflash monitor --chip "$chip"
fi
