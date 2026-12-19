#!/usr/bin/env bash
# Runs inside the build container (tools/repro-build.sh), in /openebus: builds
# the boards in $BOARDS for each channel in $CHANNELS (comma-separated) and
# writes the unsigned images openebus-<board>-<version>-<channel>.bin, per
# board the bootloader and partition table for a USB install
# (boot-<board>-<version>.bin, 0x0..0x9000, as tools/flash.sh; the same for
# every channel) and SHA256SUMS to /out.
set -euo pipefail

# board id, cargo feature, target, chip
declare -A feature=([ebus-v5]=board-ebus-v5 [ebus-c6]=board-ebus-c6 [ebus-c5]=board-ebus-c5
  [devkit-c3]=board-devkit-c3 [devkit-c6]=board-devkit-c6)
declare -A target=([ebus-v5]=riscv32imc-unknown-none-elf [ebus-c6]=riscv32imac-unknown-none-elf
  [ebus-c5]=riscv32imac-unknown-none-elf [devkit-c3]=riscv32imc-unknown-none-elf
  [devkit-c6]=riscv32imac-unknown-none-elf)
declare -A chip=([ebus-v5]=esp32c3 [ebus-c6]=esp32c6 [ebus-c5]=esp32c5 [devkit-c3]=esp32c3
  [devkit-c6]=esp32c6)

[[ -n ${OPENEBUS_TRUSTED_KEYS:-} ]] || unset OPENEBUS_TRUSTED_KEYS
[[ -n ${OPENEBUS_DEFINITIONS_KEYS:-} ]] || unset OPENEBUS_DEFINITIONS_KEYS
version=$(sed -n 's/^version *= *"\(.*\)"/\1/p' firmware/Cargo.toml | head -1)

(cd firmware-ui && npm ci --no-audit --no-fund --loglevel=error && npm run build >/dev/null)

cd firmware
rm -f /out/*.bin /out/SHA256SUMS /tmp/merged.bin
IFS=, read -ra channels <<<"${CHANNELS:-dev}"
for channel in "${channels[@]}"; do
  export OPENEBUS_CHANNEL=$channel
  for board in $BOARDS; do
    [[ -n ${feature[$board]:-} ]] || { echo "unknown board $board" >&2; exit 2; }
    echo "== $board ($channel)"
    cargo build --release --locked --quiet --no-default-features \
      --features "${feature[$board]},tls" --target "${target[$board]}"
    file=openebus-$board-$version-$channel.bin
    espflash save-image --chip "${chip[$board]}" \
      "target/${target[$board]}/release/openebus-firmware" "/out/$file" >/dev/null
    boot=/out/boot-$board-$version.bin
    if [[ ! -e $boot ]]; then
      espflash save-image --chip "${chip[$board]}" --merge --skip-padding \
        --partition-table partitions.csv \
        "target/${target[$board]}/release/openebus-firmware" /tmp/merged.bin >/dev/null
      head -c $((0x9000)) /tmp/merged.bin >"$boot"
    fi
  done
done
cd /out
sha256sum -- *.bin | tee SHA256SUMS
