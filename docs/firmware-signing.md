# Signed firmware images

Every firmware image carries build metadata and up to three RSA-3072
signatures in the format of **ESP32 Secure Boot V2**. The adapter only installs
an update over the network if the new image carries a valid signature from a
key that the *running* firmware trusts.

Nothing on the chip is locked: the firmware checks the signatures itself, in
software, and anyone with physical access can still flash any firmware over
USB, including one that trusts their own key. Because the signature is the
one the ESP-IDF bootloader checks, an adapter can optionally be switched to
hardware-enforced Secure Boot later with the same images and keys (see
[Secure Boot on the chip](#secure-boot-on-the-chip-optional)).

The same signed file is used for every way of installing:

- network update: `POST /update`, or downloaded from a server ([updates.md](updates.md));
- USB: `espflash write-bin 0x10000 openebus.bin` (plus `espflash erase-parts
  otadata`); `cargo run` does this with `tools/flash.sh`.

## Image layout

`espflash save-image` turns the ELF into an ESP application image; signing
pads it and appends the signature sector:

```
0x000  image header (24 bytes) + extended header
0x018  segment 0 header (8 bytes): load address 0x3c000020 (flash rodata)
0x020  ESP app descriptor, 256 bytes (esp_app_desc!, section .flash.appdesc)
0x120  openebus metadata block, 128 bytes (section .flash.appdesc.oefw)
0x1a0  rest of segment 0, further segments
 ...   zero padding, XOR checksum byte (image ends 16-byte aligned + 32)
       SHA-256 of all bytes before it (extended header: hash_appended = 1)
       ----- end of the ESP image as written by espflash -----
 ...   0xFF padding up to the next 4096-byte boundary
N*4096 signature sector, 4096 bytes: 3 signature blocks of 1216 bytes, 0xFF
```

The esp-hal linker script (`ld/sections/rodata.x`) puts `.flash.appdesc`
first in flash rodata and `.flash.appdesc.*` right behind it, so a `#[used]`
static in section `.flash.appdesc.oefw` lands at image offset 0x120 without a
linker script of our own. This works from the library crate too: the `#[used]`
static `openebus_firmware::image::FIRMWARE_BLOCK` survives linking (checked
with `espflash save-image`, release and dev profile). Readers do not rely on
this blindly: the metadata is only used if the app descriptor magic
`0xabcd5432` is at 0x20 and the block magic `OEFW` is at 0x120.

Signing does not change a single byte of the ESP image: the ESP checksum and
appended SHA-256 stay as espflash wrote them, and the metadata block is
written entirely by the compiler.

## The metadata block

All integers little-endian, written at compile time (`build.rs`).

| Offset | Size | Field |
|---|---|---|
| 0 | 4 | magic `OEFW` |
| 4 | 2 | format version, 1 |
| 6 | 2 | flags: bit 0 = built from a dirty work tree |
| 8 | 2 | block size, 128 |
| 10 | 2 | ESP chip id, as in the image header (ESP32-C3 = 5) |
| 12 | 4 | reserved, 0 |
| 16 | 16 | board id, NUL-padded (`ebus-v5`) |
| 32 | 32 | version, NUL-padded, as `git describe`: `0.2.0` (the commit tagged `v0.2.0`), `0.2.0-5-g34cad8f3` (five commits after it), `0.1.0-g34cad8f3` (no tag yet: the `Cargo.toml` version), `-dirty` appended for uncommitted changes |
| 64 | 16 | release channel, NUL-padded (`dev`, `beta`, `release`, ...) |
| 80 | 16 | git commit, NUL-padded (`5b6ef7f0`, `5b6ef7f0-dirty`) |
| 96 | 8 | image time, Unix seconds: the **commit time** of a clean build (from git, or `OPENEBUS_COMMIT_TIME` without `.git`); the **build time** (current time) of a build with uncommitted changes or no known commit, which is then flagged dirty. The dirty flag says which one it is. Orders updates (must be later than the running firmware's) |
| 104 | 24 | reserved, 0 |

Text fields are UTF-8, NUL-padded, and must not use the full field width
(the last byte is always NUL).

The **secure version** is not in our block: it is the `secure_version` field
of the ESP app descriptor (image offset 0x24, u32), the counter the ESP-IDF
bootloader's anti-rollback compares with the eFuse. It is set at build time
with `ESP_BOOTLOADER_ESP_IDF_CONFIG_SECURE_VERSION` (esp-config, default 0)
and is covered by the signature like everything else. It is only raised when
an older firmware must never run again (e.g. after a security fix), not for
every release.

## The signature sector

This is the Secure Boot V2 format of ESP-IDF (`espsecure.py sign_data
--version 2`, RSA scheme), reference: esptool `espsecure/__init__.py`.

The signed data is the whole file before the signature sector: the ESP image
plus its 0xFF padding to a multiple of 4096 bytes. The *image digest* is
SHA-256 over these bytes. The signature sector follows directly and is 4096
bytes: up to three signature blocks of 1216 bytes, the rest 0xFF.

A signature block:

| Offset | Size | Field |
|---|---|---|
| 0 | 1 | magic `0xE7` |
| 1 | 1 | version `0x02` (RSA-3072-PSS) |
| 2 | 2 | 0 |
| 4 | 32 | image digest, SHA-256 |
| 36 | 384 | RSA modulus n, little-endian |
| 420 | 4 | RSA exponent e |
| 424 | 384 | R² mod n (`rinv`), little-endian, for the RSA peripheral |
| 808 | 4 | −n⁻¹ mod 2³² (`m'`), for the RSA peripheral |
| 812 | 384 | RSA-PSS signature, little-endian |
| 1196 | 4 | CRC-32 of bytes 0..1196 |
| 1200 | 16 | 0 |

A block is *present* if magic, version and CRC are right (an 0xFF block is
empty). The signature is RSASSA-PSS with SHA-256, MGF1-SHA-256 and a 32-byte
salt over the image digest (the digest is the "message hash"; the signature
is the big-endian RSA value byte-reversed).

The **key id** of a public key is SHA-256 over the 776 bytes n ‖ e ‖ rinv ‖
m' as they appear in the block (offsets 36..812). This is exactly the *public
key digest* that Secure Boot burns into an eFuse (`espsecure.py
digest_sbv2_public_key`). The firmware trusts a list of key ids. A block counts
as a valid signature by a trusted key if it is present, its digest equals the
image digest, SHA-256 of its key material is a trusted key id, and the
signature verifies with (n, e). rinv and m' are covered by the key id, so they
cannot be swapped.

Each block signs the same digest, so blocks are independent: a second key
can sign an already signed image (co-signing, key rotation) without
invalidating the first signature. At most three, a fixed limit of the format
(and of the eFuse, which has three key digest slots).

RSA-PSS is randomised (the salt), so signing the same image twice gives
different signatures; the image bytes are unaffected. `espflash save-image`
itself is deterministic: the same ELF gives a bit-identical image, and the
ELF of a commit built with `tools/repro-build.sh` is reproducible (see
[releases.md](releases.md)): its time is the commit time.

### Signing

1. Read the file. If its length is a multiple of 4096 and its last 4096 bytes
   start with a present signature block, it is already signed: the data is
   everything before the last sector, the existing present blocks are kept.
   Otherwise the whole file is the data.
2. Check the data: a valid ESP image (header, segments, checksum, appended
   hash) followed by nothing but 0xFF padding to a 4096 boundary; the
   metadata block (app descriptor magic, `OEFW`, format 1, size 128). Pad
   with 0xFF to the 4096 boundary if needed.
3. Refuse if the key already has a block or all three are used. For an
   already signed image, refuse if an existing block's digest differs from
   the data's digest (the image was modified after signing).
4. Sign, append the new block after the existing ones, fill the sector with
   0xFF, write atomically.

Our tool and `espsecure.py` are interchangeable: an image signed by one
verifies with the other, and `espsecure.py sign_data --version 2
--append_signatures` can co-sign an image signed by our tool and vice versa
(checked by a test with an image signed by espsecure).

Merged full-flash images are not signed: the signature sector must follow
the app image, and in a merged image the app is not the last thing that
belongs to it. Tools sign the app image and write bootloader and partition
table separately.

## Keys

Keys are RSA-3072 with e = 65537, stored as PEM, as `espsecure.py
generate_signing_key --version 2 --scheme rsa3072` makes them:

- `<name>.pem`: the private key (PKCS#1 `RSA PRIVATE KEY` or PKCS#8). Never on
  the device.
- `<name>.pub.pem`: the public key (`PUBLIC KEY`, SPKI).

`firmware/keys/` holds the public keys a build may trust, and the **official
test key** with its private half (`test.pem`, `test.pub.pem`). Since the test
key's secret is public, an image signed only with it proves nothing about its
origin; it exists so that every build is signed and a fresh checkout works
without any setup. Release keys keep their private half outside the
repository (offline or a CI secret); only `<name>.pub.pem` is committed. A
Secure Boot device must never get the test key's digest in its eFuses.

`build.rs` computes the key ids and compiles them into the firmware:
`OPENEBUS_TRUSTED_KEYS` is a comma-separated list of key names from
`firmware/keys/` or absolute paths to `<name>.pub.pem` files elsewhere
(default: all `*.pub.pem` in `firmware/keys/`), so a user's own key can be
trusted alone or next to the official ones without copying it into the
repository (see [firmware/keys/README.md](../firmware/keys/README.md#using-your-own-key)).
A release build trusts only
the release key(s); a development build also trusts the test key, so a
development adapter can move to a release. The build fails if the list is
empty, there are more than three keys, or a named key file is missing or not
an RSA-3072 public key with e = 65537. The block's release channel is
`OPENEBUS_CHANNEL` (default `dev`).

```sh
OPENEBUS_CHANNEL=release OPENEBUS_TRUSTED_KEYS=release cargo build --release
```

The table is `openebus_firmware::image::TRUSTED_KEYS` (32-byte key ids) with
the names in `TRUSTED_KEY_NAMES`.

### Owner keys

The owner of an adapter can add up to three keys of their own to the keys
the firmware trusts, without building a firmware for it: Settings → "Your
signing keys" in the web interface, `POST /api/owner-keys`, or
`owner-key add <key id> <name>` on the serial console. The key id is
`openebus image key-id <key.pem>`. Firmware signed by an owner key then
installs like an official build (upload, update server) without skipping
the signature check; the status shows it as signed by `owner: <name>`.

- **Adding over the network needs the button**: the request waits up to
  60 s for a short press (like a firmware upload that is not signed by a
  trusted key), so a stolen password is not enough to make the adapter
  trust someone else's firmware. The console needs no press (it is
  physical access already). Removing a key only needs the login. On a
  board without a button the firmware reads (the Shield v5 for now), keys
  are added on the console only.
- Stored in the settings (NVS key `oe_owner_keys`): a factory reset or
  erasing the flash removes them. Nothing is written to the chip's eFuses;
  with Secure Boot on, the bootloader still accepts only the chip's keys.
- Three fixed slots behind the compiled-in keys (the signature status refers
  to keys by position, so removing one does not move the others;
  `openebus_device::ownerkeys`, `firmware/src/trust.rs`). The boot
  self-check uses the keys of that boot: a key added later shows on the
  running firmware after the next restart.

## The command line tool

The `image` commands of `openebus-cli` (binary `openebus`) work offline and
need no adapter:

```sh
openebus image keygen <name> [--dir <dir>]        # <name>.pem + <name>.pub.pem, refuses to overwrite
openebus image sign --key <name.pem> <in.bin> [-o <out.bin>]   # next free block, in place without -o
openebus image verify [--trust <name.pub.pem>]... [--keys-dir <dir>] <image.bin>
openebus image show <image.bin>                   # ESP image, app descriptor, metadata, signature blocks, key ids
openebus image key-id <name.pub.pem|name.pem>     # key id = Secure Boot public key digest
openebus image publish --server-dir <dir> <signed.bin>   # image + manifest.json for an update server
```

`verify` exits non-zero unless some block is a valid signature by a trusted
key (default keys: `firmware/keys/`). Images without the metadata block are
reported as such by `show`; `sign` refuses them; `verify` checks their
signatures but says that there is no metadata.

## USB flashing: `tools/flash.sh`

`tools/flash.sh [<elf>]` (the cargo runner of `firmware/`) runs `espflash
save-image --merge` for bootloader and partition table and `espflash
save-image` for the app, signs the app (`SIGNING_KEY`, default
`firmware/keys/test.pem`), verifies it, writes bootloader and partition table
(0x0..0x9000) and the signed app (0x10000) with `espflash write-bin`, erases
`otadata` and shows the log (`NO_MONITOR=1` to skip). NVS at 0x9000 is
deliberately not written, so the saved WiFi setup survives. `DRY_RUN=1`
prints the espflash commands instead of running them.

## Checking an update on the adapter

`openebus_device::ota::receive` (hardware independent, tested on the host):

1. **Header.** The upload is buffered until 0x1a0 bytes are there, then
   `check_header` rejects, before anything is written to flash and before the
   sink erases anything, if: the upload size is not a multiple of 4096 or
   less than 8192 (an image that has not been signed: `Unsigned`), it exceeds
   the slot, the layout checks fail, or the update policy refuses the
   metadata (other board or chip). This early check is only ever a
   rejection; nothing is accepted on unverified data. An untrusted key can
   only be detected at the end, because the
   signature sector comes last.
2. `OtaSink::begin` (esp-hal-ota `begin`, CRC-32 from the request, for its
   read-back check of the flash) is called only now. All bytes, the
   signature sector included (the bootloader needs it for Secure Boot), are
   streamed into the inactive slot; the bytes before the last 4096 go into
   the digest, the last 4096 are kept in RAM.
3. When the image is complete (and the sink's CRC check passed), check the
   signature blocks: the update is accepted if at least one is a valid
   signature by a trusted key. Only then `finish()` makes the slot bootable.
   Otherwise the slot is left inactive and the stream ends with `ERROR:`.

Errors (`OtaError`). Header rejections come as a plain HTTP error before the
stream starts; later ones as the final `ERROR:` line of the `200` stream. The
body is always `ERROR:<message>`.

| Error | When | HTTP | Message |
|---|---|---|---|
| `Layout` | not an openebus image (format 1), too short | 400 | not an openebus firmware image |
| `Policy(Board)` / `Policy(Chip)` | other board / chip | 400 | image is for another board / chip |
| `TooLarge` | larger than the slot | 400 | image does not fit the update slot |
| `Unsigned` | size not 4096-aligned (header) or no present block (end) | 403 / stream | image is not signed |
| `UntrustedKey` | blocks present, none by a trusted key | stream | image is not signed by a trusted key |
| `BadSignature` | a block by a trusted key, but digest or signature wrong | stream | invalid signature, image modified or damaged |
| `SecureBoot` | chip enforces Secure Boot, image not signed by a non-revoked chip key (or foreign/unaligned with skip) | 403 / stream | chip enforces Secure Boot: image is not signed by a key of the chip |
| `SecureVersion` | Secure Boot chip, image `secure_version` below the eFuse counter | 400 | secure version lower than the chip's |
| `Begin`, `Write`, `Activation` | flash errors | stream | ota begin failed, write failed, activation failed |
| `Incomplete` | all bytes arrived, CRC mismatch | stream | upload ended before image was complete (crc mismatch) |
| `ConnectionLost` | upload cut short | stream | connection lost |

The same core runs a download from an update server (`OtaSession`, `feed`
and `finish` instead of the socket loop; no `PROGRESS` lines). A server
update (`Source::Server`) adds rules, all `OtaError::Server(..)` (HTTP 400
text, or the status's `last_error`): `SignatureCheck::Required` only; size and
CRC as in the manifest; the signed board, channel (also the one the user
selected), version, commit, build time and `secure_version` equal the
manifest; the signed build time later than the running firmware's and the
`secure_version` not lower ([updates.md](updates.md)). Like the other header
checks they only reject early; the signature at the end still decides.

The **update policy** is a function of the running firmware's metadata and
app descriptor and the new image's. It is part of each firmware version, so
rules like "never a lower `secure_version`", "never downgrade" or "stay on
the release channel" can be added later without changing the format. The
first version only requires matching board and chip (`ota::update_allowed`).

The header check does not walk the ESP image of an upload (its segment
headers are spread over the whole stream); that the image ends before the
signature sector and that only 0xFF lies between them is covered by the
digest of a signed image, and checked by the boot self-check.

### Skipping the signature check (manual upload only)

`POST /update?...&signature=skip` (web interface: "Skip the signature check";
`NO_SIGNATURE_CHECK=1 tools/ota-update.sh <adapter>`) turns the signature
check off for that one upload (`SignatureCheck::Skip` in `OtaParams`). It is a
property of the upload request made by the user, not a setting, and the
download of updates from a server always uses
`SignatureCheck::Required` (`Source::Server` refuses anything else). Any other value of `signature` gives 400. The
usual authentication of `/update` applies.

**The button confirms it.** An image that is not signed by a key the
firmware trusts (unsigned, untrusted key, invalid signature, foreign) is
written and verified, then the adapter streams a `CONFIRM:` line and waits
60 s for a short press of the button before it activates the image;
without the press the upload ends with `ERROR:not confirmed with the button
on the adapter` and the running firmware stays. An image signed by a
trusted key needs no press, skip or not. So a stolen password is not
enough to install arbitrary firmware over the network: that takes
someone at the device (or USB). The button confirms one thing at a time:
while a button login waits for its press, such an upload is refused
(`ERROR:the button is waiting to confirm something else ...`), and while an upload
waits, a button login cannot start. On a board without a button the
firmware reads (the Shield v5 for now) such an upload ends with `ERROR:not
confirmed ...` at once: use USB, or sign the image with an owner key.

With `Skip`, any size is accepted. An image with an `OEFW` block must still
parse and pass the update policy (board, chip), so an openebus image for
another board is refused. If the image has a signature sector (size a
multiple of 4096, present blocks at the end) the adapter still checks it and
logs the result (unsigned / signed by a trusted key / untrusted / INVALID)
next to a warning that the check was skipped. After the reboot the boot
self-check reports the image as `unsigned`, `untrusted` or `invalid`, as for
any such image.

An image without the `OEFW` block (a foreign firmware) is accepted too, as
long as it looks like an ESP app image for the running chip: first byte
`0xE9` and chip id (u16 at offset 12) equal to the running chip (ESP32-C3),
at least 24 bytes. Otherwise: 400. The board cannot be checked then, and the
device logs a warning. Skip therefore accepts any ESP32-C3 app image, and a
foreign firmware has no way back over this OTA path: recovery is via USB or
whatever that firmware offers. `SIGNING_KEY=none` makes `ota-update.sh`
upload the image unsigned (only together with `NO_SIGNATURE_CHECK=1`).

## Boot self-check

A few seconds after boot (once the network is up) the firmware checks its own
image in flash the same way as an update and reports the result in the
status API (`firmware.signature`, see
[websocket-api.md](websocket-api.md#status-json)), the status page, the serial
console (`status`) and the log. It is not a security boundary (anyone who can
flash can also flash a firmware that lies), but it tells the user what is
running: signed by `release`, signed only by the public `test` key (the web
interface flags this), or not signed.

The signatures exist only in flash, so the check reads the running image back
(`openebus_device::selfcheck`, `firmware/src/image.rs`):

1. **Running partition.** esp-hal-ota `Ota::booted_partition` (from the flash
   MMU mapping of the executing code): exact, even if both slots hold the
   same build. Fallback (factory/test app): the first app slot whose metadata
   block equals the compiled block.
2. Read the header. Not an openebus image, or metadata (all 128 bytes)
   different from the compiled block: `mismatch`.
3. Walk the ESP image header and segment headers to find the end of the
   image, round up to 4096: the signature sector must be there, inside the
   partition, and the bytes in between must be 0xFF. No present block:
   `unsigned`.
4. Stream the data in 2 KB chunks into the digest (the task sleeps 1 ms
   between chunks so the eBUS and the HTTP server keep running) and check
   all blocks: `signed` with the list of every trusted key that has a valid
   signature; blocks present but none by a trusted key: `untrusted`; a
   trusted block that does not verify, or a bad layout: `invalid`. A flash
   read error gives `error`.

If the sector has no present block, or only blocks by untrusted keys, the
image is not hashed at all (`unsigned`, `untrusted` within milliseconds).
Until the task is done the status says `pending`.

Flashing only erases what it writes, so the signature sector of an earlier,
longer image could survive behind a new unsigned one and be taken for its own
(`invalid`, or even `signed` if the data before it is identical). An OTA update
therefore blanks the sector right after the new image's last 4096 boundary
before activating it (`FlashSink::clear_stale_sector`). A plain `espflash
write-bin` of an unsigned image over a signed build does not; signed images
(and `tools/flash.sh`, which always signs) are not affected.

The upload page of the setup access point (`esp-hal-wifimanager` feature
`ota`, not enabled) is switched off: it would bypass the check. Recovery is
over USB.

## RSA on the adapter

The firmware verifies RSA-3072-PSS in software (RustCrypto `rsa` 0.9, no_std with
`alloc`; 0.10 is not usable: its `crypto-bigint` needs `alloc::sync::Arc`, and the
ESP32-C3 has no atomics. `num-bigint-dig` uses `spin`, which needs atomics too:
`openebus-image` enables `spin/portable_atomic` for such targets; esp-hal
already enables portable-atomic's `unsafe-assume-single-core` (interrupt
masking), which excludes its `critical-section` feature, so `openebus-image`
must not enable that one). Measured on riscv32imc with `opt-level = "s"` and
LTO: about 29 KB of code for `verify_sector` on top of SHA-256; with e = 65537
a verification is 17 modular multiplications. On the ESP32-C3 (160 MHz) one
RSA-3072 verification takes about 145 ms (logged as `OTA: RSA signature
verification took N ms`); the boot self-check of the 0.9 MB image takes about
1.4 s including the 1 ms pauses between flash reads (`checked in N ms`). The signature block already carries rinv and
m' for the C3's RSA peripheral, so hardware acceleration can be added later
without a format change. Code size is watched: the image must stay well
inside the 1.94 MB OTA slot.

## Secure Boot on the chip (optional)

The image format is ready for it, and the firmware knows about it (below). To
make an adapter enforce the signatures in hardware:

- build the ESP-IDF bootloader with `CONFIG_SECURE_BOOT_V2_ENABLED` (RSA) and
  sign it with the release key(s); espflash's bundled bootloader has Secure
  Boot disabled;
- burn the key digests (`openebus image key-id`, equal to `espsecure.py
  digest_sbv2_public_key`) into the eFuses and enable Secure Boot. This is
  irreversible: from then on the chip only runs firmware signed by those
  keys, USB flashing of anything else is impossible, and ROM download mode
  and JTAG are usually restricted too;
- optionally anti-rollback (`CONFIG_BOOTLOADER_APP_ANTI_ROLLBACK`): the
  bootloader refuses an app whose `secure_version` is below the eFuse
  counter (16 steps on the C3). The counter is raised once an update with a
  higher `secure_version` has confirmed itself; with esp-hal our firmware
  would have to burn that bit itself.

Devices without Secure Boot ignore the signature sector at boot and keep
working as described above.

### What the firmware does on a Secure Boot chip

The firmware **never writes eFuses**: nothing in the firmware calls an eFuse
write or burn function, and it does not raise the anti-rollback counter.
Enabling Secure Boot is done by the user, outside the firmware. It only
*reads* the eFuses (esp-hal `efuse::read_field_le` / `read_bit`, API behind
esp-hal's `unstable` feature, already enabled; `firmware/src/secure_boot.rs`):
`SECURE_BOOT_EN`, `SECURE_BOOT_KEY_REVOKE0..2`, `KEY_PURPOSE_0..5`,
`RD_DIS` (read-protected key blocks), `BLOCK_KEY0..5`, `SECURE_VERSION`, and
for information `DIS_DOWNLOAD_MODE`, `ENABLE_SECURITY_DOWNLOAD`,
`DIS_PAD_JTAG`, `DIS_USB_JTAG`, `SOFT_DIS_JTAG`. Interpreting them is
host-tested code (`openebus-device/src/secureboot.rs`):

- a key block with purpose 9, 10, 11 (`SECURE_BOOT_DIGEST0..2`) holds the
  digest of slot 0, 1, 2 (32 bytes, as stored by `espefuse burn_key_digest`:
  the same value as our key id); `SECURE_BOOT_KEY_REVOKEn` revokes slot n;
- the anti-rollback version is the number of set bits of `SECURE_VERSION`
  (16 bits, a thermometer code, as in ESP-IDF).

The result is reported at boot (log), in `/api/status` (`firmware.secure_boot`,
see [websocket-api.md](websocket-api.md#status-json)), `/status`, the console
and the web interface ("Secure Boot: off" or "on (keys: ...)"). If Secure Boot
is on and the public test key is a non-revoked key of the chip, all of them
show a prominent warning: its private half is public, so anybody could sign
firmware for that adapter. With Secure Boot on, the boot self-check also
reports whether the running image carries a valid signature by a non-revoked
chip key (`image_signed_by_chip_key`).

The **update policy** changes only when `SECURE_BOOT_EN` is set (otherwise
everything above stays as it is). The bootloader refuses an image that is not
signed by a non-revoked chip key, so the adapter does too, before it would
activate such an image and brick itself:

- the image must carry a valid signature by a non-revoked eFuse key (checked
  at the end of the upload, with the signature sector). Otherwise:
  `chip enforces Secure Boot: image is not signed by a key of the chip`
  (HTTP 403 / `ERROR:` line);
- in the normal mode the signature must also be by a key this firmware trusts,
  as before (a firmware can trust a key that is not in the eFuses, or the
  other way round: then the update is refused);
- with `signature=skip` the firmware trust list is not required, but the
  chip key still is. A foreign image (no `OEFW` block) or one that cannot
  hold a signature sector (size not a multiple of 4096) is refused right at
  the start with the same error;
- anti-rollback: an image whose app descriptor `secure_version` is lower than
  the eFuse counter is refused in both modes, at the start (HTTP 400,
  `secure version lower than the chip's`). The firmware always checks this on
  a Secure Boot chip, whether or not the bootloader's anti-rollback option is
  enabled;
- an image modified after signing is `invalid signature` as always.

If the key block of a digest is read-protected the firmware cannot compare
signers and refuses every update on that chip (fail safe).

The byte order of the digest in the key block follows ESP-IDF (bytes as
stored, no reversal); this was not yet verified on a chip with a burned
digest.

## Code

| Where | What |
|---|---|
| `openebus-image/` (`no_std` + `alloc`) | metadata block, ESP image walk, signature sector parsing, key ids, streaming digest, RSA-PSS verification; behind feature `sign`: signing, key files |
| `firmware/src/image.rs` | the block static in `.flash.appdesc.oefw`, trusted key ids from `build.rs`; boot self-check task (`self_check`, `signature()`) |
| `firmware/build.rs` | metadata env vars (`OPENEBUS_VERSION` from `git describe`, `OPENEBUS_COMMIT`, `_DIRTY`, `_BUILD_TIME`, `_CHANNEL`), trusted key ids |
| `openebus-device/src/ownerkeys.rs`, `firmware/src/trust.rs` | owner keys: slots, storage, the trusted keys (compiled-in and owner) for uploads, server updates and the self-check |
| `tools/flash.sh` | USB: save-image, sign app, `write-bin`, erase `otadata`, monitor |
| `openebus-device/src/selfcheck.rs` | `SignatureStatus`, check of the flash image against the compiled block and the trusted keys |
| `openebus-device/src/ota.rs` | `receive` (header check, streaming digest, signature check, the button confirmation via `Confirm`), `update_allowed` policy, `OtaError`; extra rules on a Secure Boot chip (`Running::secure_boot`) |
| `firmware/src/leds.rs` | `ConfirmButton`: the button confirms one thing at a time (upload, owner key; button logins in `auth.rs`) |
| `openebus-device/src/secureboot.rs`, `firmware/src/secure_boot.rs` | raw eFuse values (read only) to `SecureBootState`: key slots, revocation, anti-rollback counter |
| `openebus-cli` | `image keygen`, `sign`, `verify`, `show`, `key-id` |
| `tools/ota-update.sh` | build, `save-image`, sign (`SIGNING_KEY`, default test key), verify, log in (`OPENEBUS_PASSWORD`, challenge login), upload (`DRY_RUN=1`: stop before the upload) |
| `firmware/keys/` | `test.pem`, `test.pub.pem`, release `*.pub.pem` |
