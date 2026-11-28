#!/usr/bin/env bash
# Builds the firmware and uploads it to a running adapter over WiFi.
#
# usage: tools/ota-update.sh <adapter-host-or-ip>
#   CHIP=esp32c3 (default) selects the chip for the image;
#   extra cargo arguments (e.g. board features) can be given in CARGO_ARGS;
#   SIGNING_KEY=<file.pem>[,<file.pem>...]  private key(s) to sign with, one
#                           signature block each (default firmware/keys/test.pem);
#   OPENEBUS_CLI=<binary>   use this `openebus` binary instead of `cargo run -p openebus-cli`;
#   NO_SIGNATURE_CHECK=1    ask the adapter to skip the signature check for this
#                           upload (`signature=skip`); the image is still signed
#                           unless SIGNING_KEY=none (then it is uploaded unsigned);
#   DRY_RUN=1               build, sign and verify, but do not upload;
#   OPENEBUS_PASSWORD: the adapter's password, once one is set.
# The adapter only accepts an image signed by a key it trusts (unless
# NO_SIGNATURE_CHECK=1; board and chip are still checked).
set -euo pipefail

host=${1:?usage: $0 <adapter-host-or-ip>}
chip=${CHIP:-esp32c3}
root=$(cd "$(dirname "$0")/.." && pwd)
key=${SIGNING_KEY:-$root/firmware/keys/test.pem}
query=
if [[ -n ${NO_SIGNATURE_CHECK:-} ]]; then
  query='&signature=skip'
  echo "WARNING: the adapter is asked to skip the signature check for this upload" >&2
elif [[ $key == none ]]; then
  echo "error: SIGNING_KEY=none (unsigned image) needs NO_SIGNATURE_CHECK=1" >&2
  exit 1
fi

openebus() {
  if [[ -n ${OPENEBUS_CLI:-} ]]; then
    "$OPENEBUS_CLI" "$@"
  else
    (cd "$root" && cargo run -q -p openebus-cli -- "$@")
  fi
}

cd "$root/firmware"
# shellcheck disable=SC2086
cargo build --release ${CARGO_ARGS:-}
elf=$(ls -t target/*/release/openebus-firmware | head -1)

img=$(mktemp --suffix .bin)
trap 'rm -f "$img"' EXIT
espflash save-image --chip "$chip" "$elf" "$img" >/dev/null
if [[ $key == none ]]; then
  echo "WARNING: uploading an UNSIGNED image" >&2
else
  IFS=, read -ra keys <<<"$key"
  trust=()
  for k in "${keys[@]}"; do
    openebus image sign --key "$k" "$img" >/dev/null
    trust+=(--trust "$k")
  done
  openebus image verify "${trust[@]}" "$img" >&2 \
    || echo "warning: this firmware does not trust ${key}" >&2
fi

size=$(stat -c %s "$img")
crc=$(python3 -I -c 'import sys, zlib; print(zlib.crc32(open(sys.argv[1], "rb").read()))' "$img")
if [[ -n ${DRY_RUN:-} ]]; then
  echo "[dry run] would upload $elf ($size bytes, crc $crc) to $host"
  exit 0
fi
echo "uploading $elf ($size bytes, crc $crc) to $host"

# The adapter streams PROGRESS:/DONE:/ERROR: lines; show the last one.
# A rejected image gets an HTTP error (400/403) with an ERROR: line.
auth=()
if [[ -n ${OPENEBUS_PASSWORD:-} ]]; then
  auth=(-u ":$OPENEBUS_PASSWORD")
fi
# The adapter restarts after DONE: and now closes the connection first; stop
# reading at the first DONE:/ERROR: line regardless, so a connection that
# is left open cannot hold us up.
result=
while IFS= read -r line; do
  printf '%s\n' "$line" >&2
  case $line in
    DONE:* | ERROR:*)
      result=$line
      break
      ;;
  esac
done < <(curl -sS -N --fail-with-body --max-time 300 "${auth[@]}" \
  -H 'Content-Type: application/octet-stream' \
  --data-binary @"$img" \
  "http://$host/update?size=$size&crc=$crc$query")
[[ $result == DONE:* ]]
