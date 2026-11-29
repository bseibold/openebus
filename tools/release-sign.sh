#!/usr/bin/env bash
# Signs the unsigned release images of a directory, on the signing machine
# (offline). Checks the images against SHA256SUMS first (the checksums your
# own reproducible build and the GitHub release agreed on), then signs every
# image with each key and verifies the result. See docs/releases.md.
#
# usage: tools/release-sign.sh <dir> <key.pem>...
#   <dir>      unsigned openebus-*.bin and SHA256SUMS (tools/repro-build.sh)
#   <key.pem>  private release key(s); one signature block each
#   OPENEBUS_CLI=<binary>  use this `openebus` binary instead of `cargo run`
#
# Output: <dir>/signed/openebus-*.bin (signed), the boot-*.bin copied as they
# are (bootloader and partition table, not signed) and <dir>/signed/SHA256SUMS.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
dir=${1:?usage: $0 <dir> <key.pem>...}
shift
[[ $# -gt 0 ]] || { echo "no key given" >&2; exit 2; }
keys=("$@")

openebus() {
  if [[ -n ${OPENEBUS_CLI:-} ]]; then
    "$OPENEBUS_CLI" "$@"
  else
    (cd "$root" && cargo run -q -p openebus-cli -- "$@")
  fi
}

dir=$(cd "$dir" && pwd)
(cd "$dir" && sha256sum --quiet -c SHA256SUMS)
echo "unsigned images match SHA256SUMS"

mkdir -p "$dir/signed"
trust=()
for key in "${keys[@]}"; do
  key=$(cd "$(dirname "$key")" && pwd)/$(basename "$key")
  trust+=(--trust "$key")
done
for image in "$dir"/openebus-*.bin; do
  out=$dir/signed/$(basename "$image")
  cp "$image" "$out"
  for key in "${keys[@]}"; do
    openebus image sign --key "$(cd "$(dirname "$key")" && pwd)/$(basename "$key")" "$out"
  done
  # a valid signature by one of the release keys
  openebus image verify "${trust[@]}" "$out" >/dev/null
  echo "signed $(basename "$out")"
done
shopt -s nullglob
for boot in "$dir"/boot-*.bin; do
  cp "$boot" "$dir/signed/"
done
(cd "$dir/signed" && sha256sum -- *.bin > SHA256SUMS)
