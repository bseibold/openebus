#!/usr/bin/env bash
# Runs inside the build container (tools/repro-build.sh), in /openebus: builds
# the boards in $BOARDS and writes the unsigned images and SHA256SUMS to /out.
set -euo pipefail

# board id, cargo feature, target, chip
declare -A feature=([ebus-v5]=board-ebus-v5 [ebus-c6]=board-ebus-c6 [ebus-c5]=board-ebus-c5)
declare -A target=([ebus-v5]=riscv32imc-unknown-none-elf [ebus-c6]=riscv32imac-unknown-none-elf
  [ebus-c5]=riscv32imac-unknown-none-elf)
declare -A chip=([ebus-v5]=esp32c3 [ebus-c6]=esp32c6 [ebus-c5]=esp32c5)

[[ -n ${OPENEBUS_TRUSTED_KEYS:-} ]] || unset OPENEBUS_TRUSTED_KEYS
version=$(sed -n 's/^version *= *"\(.*\)"/\1/p' firmware/Cargo.toml | head -1)

(cd firmware-ui && npm ci --no-audit --no-fund --loglevel=error && npm run build >/dev/null)

cd firmware
rm -f /out/*.bin /out/SHA256SUMS
for board in $BOARDS; do
  [[ -n ${feature[$board]:-} ]] || { echo "unknown board $board" >&2; exit 2; }
  echo "== $board"
  cargo build --release --locked --quiet --no-default-features \
    --features "${feature[$board]},tls" --target "${target[$board]}"
  file=openebus-$board-$version.bin
  espflash save-image --chip "${chip[$board]}" \
    "target/${target[$board]}/release/openebus-firmware" "/out/$file" >/dev/null
done
cd /out
sha256sum -- *.bin | tee SHA256SUMS
