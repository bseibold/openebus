# Signed firmware images

Every firmware image carries signed build metadata and up to four Ed25519
signatures. The adapter only installs an update over the network if the new
image carries a valid signature from a key that the *running* firmware trusts.
Nothing on the chip is locked: anyone with physical access can still flash any
firmware over USB, including one that trusts their own key.

The same signed file is used for every way of installing:

- network update: `POST /update` (now), downloaded from a server (later);
- USB: `espflash write-bin 0x10000 openebus.bin` (plus `espflash erase-parts
  otadata`); `cargo run` does this with `tools/flash.sh`.

## Image layout

`espflash save-image` turns the ELF into an ESP application image:

```
0x000  image header (24 bytes) + extended header
0x018  segment 0 header (8 bytes): load address 0x3c000020 (flash rodata)
0x020  ESP app descriptor, 256 bytes (esp_app_desc!, section .flash.appdesc)
0x120  openebus firmware block, 416 bytes (section .flash.appdesc.oefw)
0x2c0  rest of segment 0, further segments
 ...   zero padding, XOR checksum byte (image ends 16-byte aligned + 32)
end-32 SHA-256 of all bytes before it (extended header: hash_appended = 1)
```

The esp-hal linker script (`ld/sections/rodata.x`) puts `.flash.appdesc`
first in flash rodata and `.flash.appdesc.*` right behind it, so a `#[used]`
static in section `.flash.appdesc.oefw` lands at image offset 0x120 without a
linker script of our own. This works from the library crate too: the `#[used]` static
`openebus_firmware::image::FIRMWARE_BLOCK` survives linking (checked with
`espflash save-image`; the offset is verified on every `show`/`sign`).
Readers do not rely on this blindly: an image is
only accepted if the app descriptor magic `0xabcd5432` is at 0x20 and the
block magic `OEFW` is at 0x120.

## The firmware block

All integers little-endian. The firmware contains the block with every field
except `signed_len` and the slots filled in at compile time (`build.rs`); the
signing tool writes `signed_len` and the slots.

| Offset in block | Size | Field | Written by |
|---|---|---|---|
| 0 | 4 | magic `OEFW` | compiler |
| 4 | 2 | format version, 1 | compiler |
| 6 | 2 | flags: bit 0 = built from a dirty work tree | compiler |
| 8 | 2 | block size, 416 | compiler |
| 10 | 2 | ESP chip id, as in the image header (ESP32-C3 = 5) | compiler |
| 12 | 4 | reserved, 0 | |
| 16 | 16 | board id, NUL-padded (`ebus-v5`) | compiler |
| 32 | 32 | version, NUL-padded (`CARGO_PKG_VERSION`) | compiler |
| 64 | 16 | release channel, NUL-padded (`dev`, `beta`, `release`, ...) | compiler |
| 80 | 16 | git commit, NUL-padded (`5b6ef7f0`, `5b6ef7f0-dirty`) | compiler |
| 96 | 8 | build time, Unix seconds (`SOURCE_DATE_EPOCH` if set) | compiler |
| 104 | 4 | `signed_len`: image bytes covered by the signatures | signing tool |
| 108 | 20 | reserved, 0 | |
| 128 | 4 × 72 | signature slots | signing tool |

Bytes 0..128 are the *metadata*. A signature slot is:

| Offset in slot | Size | Field |
|---|---|---|
| 0 | 8 | key id: first 8 bytes of SHA-256(public key); all zero = empty slot |
| 8 | 64 | Ed25519 signature |

Text fields are UTF-8, NUL-padded, and must not use the full field width
(the last byte is always NUL).

### What is signed

The image digest is SHA-256 over

```
image[0 .. 0x1a0] || image[0x2c0 .. signed_len]
```

that is: the whole image up to `signed_len`, without the four signature slots
(image offsets 0x1a0..0x2c0). `signed_len` is the image length minus 33: it
excludes the XOR checksum byte and the appended SHA-256, which change whenever
a slot is filled. The checksum and appended hash stay valid ESP image fields
(the signing tool recomputes them), so the bootloader still checks them.

Each slot signs the same message with Ed25519:

```
"openebus-fw-v1\0" || digest      (15 + 32 bytes)
```

Leaving all slots out of the digest makes the signatures independent: a second
key can sign an already signed image (co-signing, key rotation) without
invalidating the first signature.

### Signing

1. Check the ESP image (header, segments, checksum, appended hash) and the
   block (app descriptor magic at 0x20, block magic, format, block size).
2. If no slot is used yet, set `signed_len` = image length − 33. Otherwise
   `signed_len` must already have that value.
3. Refuse if the key already has a slot or all four slots are used.
4. Compute the digest, sign, write key id and signature into the first empty
   slot.
5. Recompute the XOR checksum and the appended SHA-256.

The signing tool also accepts a merged full-flash image
(`espflash save-image --merge`) and then signs the application at 0x10000
inside it.

### Reproducible images

`espflash save-image` is deterministic: the same ELF gives a bit-identical
image. The ELF itself changes with every build only through the build time
(`SOURCE_DATE_EPOCH` pins it, as for `OPENEBUS_BUILD`) and the commit. The
signature (Ed25519, deterministic) is the same for the same image and key.

## Keys

Keys are Ed25519. Files are hex text with one key per file:

- `<name>.pub`: the 32-byte public key (64 hex digits);
- `<name>.key`: the 32-byte secret seed (64 hex digits). Never on the device.

`firmware/keys/` holds the public keys a build may trust, and the **official
test key** with its secret half (`test.key`, `test.pub`). Since the test key's
secret is public, an image signed only with it proves nothing about its origin;
it exists so that every build is signed and a fresh checkout works without any
setup. Release keys keep their secret half outside the repository (offline or
a CI secret); only `<name>.pub` is committed.

`build.rs` compiles the trusted public keys into the firmware:
`OPENEBUS_TRUSTED_KEYS` is a comma-separated list of key names from
`firmware/keys/` (default: all `*.pub` there). A release build trusts only the
release key(s); a development build also trusts the test key, so a
development adapter can move to a release. The build fails if the list is
empty or a named key file is missing or not 64 hex digits. The block's
release channel is `OPENEBUS_CHANNEL` (default `dev`).

```sh
OPENEBUS_CHANNEL=release OPENEBUS_TRUSTED_KEYS=release cargo build --release
```

The table is `openebus_firmware::image::TRUSTED_KEYS` with the key names in
`TRUSTED_KEY_NAMES`.

## The command line tool

The `image` commands of `openebus-cli` (binary `openebus`) work offline and
need no adapter:

```sh
openebus image keygen <name> [--dir <dir>]            # <name>.key + <name>.pub, refuses to overwrite
openebus image sign --key <file.key> <in.bin> [-o <out.bin>]   # next free slot, in place without -o
openebus image verify [--trust <file.pub>]... [--keys-dir <dir>] <image.bin>
openebus image show <image.bin>                       # metadata, slots, ESP image info
```

`sign` accepts a plain app image or a merged full-flash image and writes
atomically. `verify` exits non-zero unless some slot holds a valid signature
by a trusted key (default keys: `firmware/keys/`). Images from firmware
without the block are reported as such by `show` and refused by `sign` and
`verify`.

## USB flashing: `tools/flash.sh`

`tools/flash.sh [<elf>]` (the cargo runner of `firmware/`) runs
`espflash save-image --merge`, signs the merged image (`SIGNING_KEY`, default
`firmware/keys/test.key`), writes bootloader and partition table (0x0..0x9000)
and the signed app (0x10000..) with `espflash write-bin`, erases `otadata` and
shows the log (`NO_MONITOR=1` to skip). NVS at 0x9000 is deliberately not
written, so the saved WiFi setup survives (a single `write-bin 0x0` of the
merged image would erase it). `DRY_RUN=1` prints the espflash commands instead
of running them.

## Checking an update on the adapter

`openebus_device::ota::receive` (hardware independent, tested on the host):

1. The first bytes of the upload contain offsets 0x20..0x2c0. The upload is
   buffered until 0x2c0 bytes are there (the first network chunk may be
   smaller), then `check_header` parses the metadata and rejects, before
   anything is written to flash and before the sink erases anything, if: the
   layout checks fail (or the upload is shorter than 0x2c0 + 33 bytes), the
   board or chip differs from the running firmware (the update policy),
   `signed_len` is 0 (unsigned) or does not match the upload size minus 33, no
   slot holds a key id the firmware trusts, or the firmware's update policy
   refuses the metadata. This early check is only ever a rejection; nothing is
   accepted on unverified data.
2. `OtaSink::begin` (esp-hal-ota `begin`, CRC-32 from the request as before,
   for its read-back check of the flash) is called only now. All bytes are
   streamed into the inactive slot and into the digest.
3. When the image is complete (and the sink's CRC check passed), verify the
   slots: the update is accepted if at least one slot holds a valid signature
   by a trusted key. Only then `finish()` makes the slot bootable. Otherwise
   the slot is left inactive and the stream ends with `ERROR:`.

Errors (`OtaError`) and their answers. Header rejections come as a plain HTTP
error before the stream starts; later ones as the final `ERROR:` line of the
`200` stream. The body is always `ERROR:<message>`.

| Error | When | HTTP | Message |
|---|---|---|---|
| `Layout` | not an openebus image, too short | 400 | not an openebus firmware image |
| `Policy(Board)` / `Policy(Chip)` | other board / chip | 400 | image is for another board / chip |
| `SignedLen` | `signed_len` is not size − 33 | 400 | signed length does not match the image size |
| `Unsigned` | no signature | 403 | image is not signed |
| `UntrustedKey` | no slot by a trusted key | 403 | image is not signed by a trusted key |
| `BadSignature` | after the upload: image modified or damaged | stream | invalid signature, image modified or damaged |
| `Begin`, `Write`, `Activation` | flash errors | stream | ota begin failed, write failed, activation failed |
| `Incomplete` | all bytes arrived, CRC mismatch | stream | upload ended before image was complete (crc mismatch) |
| `ConnectionLost` | upload cut short | stream | connection lost |

The **update policy** is a function of the running firmware's metadata and
the new image's metadata. It is part of each firmware version, so rules like
"never downgrade" or "stay on the release channel" can be added later without
changing the format. The first version only requires matching board and chip
(`ota::update_allowed`).

### Skipping the signature check (manual upload only)

`POST /update?...&signature=skip` (web interface: "Skip the signature check";
`NO_SIGNATURE_CHECK=1 tools/ota-update.sh <adapter>`) turns the signature
check off for that one upload (`SignatureCheck::Skip` in `OtaParams`). It is a
property of the upload request made by the user, not a setting, and the
future download of updates from a server must always use
`SignatureCheck::Required`. Any other value of `signature` gives 400. The
usual authentication of `/update` applies.

With `Skip` an image with an `OEFW` block must still parse and pass the
update policy (board, chip), so an openebus image for another board is
refused. Skipped are only the `Unsigned`, `SignedLen` and `UntrustedKey`
checks and the final verification. If the image is signed, the adapter still
verifies it and logs the result (unsigned / signed by a trusted key / INVALID
signature) next to a warning that the check was skipped. After the reboot the
boot self-check reports the image as `unsigned` or `invalid` in the status API,
as for any such image.

An image without the `OEFW` block (a foreign firmware) is accepted too, as
long as it looks like an ESP app image for the running chip: first byte
`0xE9` and chip id (u16 at offset 12) equal to the running chip (ESP32-C3),
at least 24 bytes. Otherwise: 400. The board cannot be checked then, and the
device logs a warning. Skip therefore accepts any ESP32-C3 app image, and a
foreign firmware has no way back over this OTA path: recovery is via USB or
whatever that firmware offers.
`SIGNING_KEY=none` makes `ota-update.sh` upload the image unsigned (only
together with `NO_SIGNATURE_CHECK=1`).

## Boot self-check

A few seconds after boot (once the network is up) the firmware checks its own
image the same way as an update and reports the result in the status API
(`firmware.signature`, see [websocket-api.md](websocket-api.md#status-json)),
the status page, the serial console (`status`) and the log. It is not a
security boundary (anyone who can flash can also flash a firmware that lies),
but it tells the user what is running: signed by `release`, signed only by the
public `test` key (the web interface flags this), or not signed.

The compiled static `FIRMWARE_BLOCK` has no `signed_len` and no slots: the
signing tool writes them into the flash copy after the build. So the check
reads the image back from flash, using `esp-storage` (`openebus_device::selfcheck`,
`firmware/src/image.rs`):

1. **Running partition.** `measure_image` (boot) asks esp-hal-ota
   (`Ota::booted_partition`), which derives it from the flash MMU mapping of
   the executing code (`esp_get_current_running_partition`): exact, even if
   both slots hold the same build. Only if that returns nothing (factory/test
   app) the first app slot (from the partition table at 0x8000) whose block
   bytes 0..104 equal the compiled block is used.
2. Read the header (0x2c0 bytes). Not an openebus image, or metadata
   (block bytes 0..104: everything but `signed_len`) different from the
   compiled block: `mismatch` (the flash copy is not what runs).
3. `signed_len` 0 or all slots empty: `unsigned`. `signed_len` beyond the
   partition or inside the header: `invalid`.
4. Stream `signed_len` bytes in 2 KB chunks into the digest (the task sleeps
   1 ms between chunks so the eBUS and the HTTP server keep running) and
   verify all slots against `TRUSTED_KEYS`: `signed` with the list of every
   trusted key that has a valid signature, else `invalid`. A flash read error
   gives `error`.

Until the task is done the status says `pending`. The hardware-independent
part (`selfcheck::begin`, `ImageCheck`, `check_image`) is tested on the host.

The upload page of the setup access point (`esp-hal-wifimanager` feature
`ota`, no longer enabled in `firmware/Cargo.toml`) is switched off: it would bypass the check. Recovery is over USB.

## Code

| Where | What |
|---|---|
| `openebus-image/` (new crate, `no_std`) | block layout, metadata parsing, streaming digest, signature verification; behind feature `sign`: signing, ESP image checksum/hash fix-up, key files |
| `firmware/src/image.rs` | the block static in `.flash.appdesc.oefw`, trusted keys from `build.rs`; boot self-check task (`self_check`, `signature()`) |
| `firmware/build.rs` | metadata env vars (`OPENEBUS_COMMIT`, `_DIRTY`, `_BUILD_TIME`, `_CHANNEL`), trusted key table |
| `tools/flash.sh` | USB: merged image, sign, `write-bin`, erase `otadata`, monitor |
| `openebus-device/src/selfcheck.rs` | `SignatureStatus`, `begin`/`ImageCheck`/`check_image`: check of the flash image against the compiled block and the trusted keys |
| `openebus-device/src/ota.rs` | `receive` (header check, streaming digest, signature check), `update_allowed` policy, `OtaError` |
| `openebus-cli` | `image keygen`, `image sign`, `image verify`, `image show` |
| `tools/ota-update.sh` | build, `save-image`, sign (`SIGNING_KEY`, default test key), verify, upload (`DRY_RUN=1`: stop before the upload) |
| `firmware/keys/` | `test.key`, `test.pub`, release `*.pub` |
