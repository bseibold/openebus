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
#                           an image not signed by a key the adapter trusts then
#                           needs a press of the adapter's button (within 60 s);
#   PROFILE=release-debug-log  build with debug and trace log lines (see
#                           docs/development.md); default release;
#   DRY_RUN=1               build, sign and verify, but do not upload;
#   OPENEBUS_PASSWORD: the adapter's password, once one is set: the script
#                           logs in with the challenge (the password is not
#                           sent) and uploads with the session cookie; firmware
#                           without the challenge login gets HTTP Basic.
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
profile=${PROFILE:-release}
cargo build --profile "$profile" ${CARGO_ARGS:-}
elf=$(ls -t target/*/"$profile"/openebus-firmware | head -1)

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
  jar=$(mktemp)
  trap 'rm -f "$img" "$jar"' EXIT
  status=$(curl -sS -o "$jar" -w '%{http_code}' --max-time 20 "http://$host/api/login/challenge")
  if [[ $status == 200 ]]; then
    # proof = HMAC(K, "openebus-login" ‖ nonce), K derived from the password
    # (docs/websocket-api.md, "Login and sessions"); the password goes by
    # the environment, not the command line
    body=$(OPENEBUS_PASSWORD=$OPENEBUS_PASSWORD python3 -I -c '
import hashlib, hmac, json, os, sys
c = json.load(open(sys.argv[1]))
pw, salt, n = os.environ["OPENEBUS_PASSWORD"].encode(), bytes.fromhex(c["salt"]), c["iterations"]
if c["scheme"] == "pbkdf2":
    k = hashlib.pbkdf2_hmac("sha256", pw, salt, n)
elif c["scheme"] == "sha256i":
    k = hashlib.sha256(salt + pw).digest()
    for _ in range(n - 1):
        k = hashlib.sha256(k + salt + pw).digest()
else:
    sys.exit("unknown key scheme " + c["scheme"])
proof = hmac.new(k, b"openebus-login" + bytes.fromhex(c["nonce"]), hashlib.sha256).hexdigest()
print(json.dumps({"nonce": c["nonce"], "proof": proof}))' "$jar")
    : >"$jar"
    status=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 20 -c "$jar" \
      -H 'Content-Type: application/json' --data "$body" "http://$host/api/login")
    if [[ $status != 200 ]]; then
      echo "error: login refused (HTTP $status): wrong OPENEBUS_PASSWORD?" >&2
      exit 1
    fi
    auth=(-b "$jar")
  elif [[ $status == 404 ]]; then
    echo "note: firmware without the challenge login, using HTTP Basic" >&2
    auth=(-u ":$OPENEBUS_PASSWORD")
  else
    echo "error: login challenge failed (HTTP $status)" >&2
    exit 1
  fi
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
