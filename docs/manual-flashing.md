# Flashing by hand

Installing a published firmware image with `esptool` (or `espflash`) instead
of the [web flasher](https://bseibold.github.io/openebus/install/): for a browser
without Web Serial, a headless machine, scripts, or because you want to see
exactly what is written. The files are on the
**[download page](https://bseibold.github.io/openebus/downloads/)**; building
from source is in [getting-started.md](getting-started.md#1-flash-the-firmware).

## What is written

The web flasher writes three files, and so do you:

| File | Offset | What |
|---|---|---|
| `boot-<board>-<version>.bin` | `0x0` | bootloader and partition table (36 864 bytes) |
| `openebus-<board>-<version>-<channel>.bin` | `0x10000` | the signed firmware, into the first app slot `ota_0` |
| `otadata-empty.bin` | `0x200000` | an empty `otadata` (8 192 bytes of `0xff`), so the bootloader starts `ota_0` even if an update had switched the chip to `ota_1` |

These files do not touch the settings (NVS at `0x9000`: WiFi, password, eBUS
address), so an install over a working adapter keeps them. The flash layout
is in [`firmware/partitions.csv`](../firmware/partitions.csv).

Take the files of **one row** of the download page: the board must be yours
(an image of another board is refused by the update server and by the
adapter's updates, and one for the right chip but the wrong board starts with
the wrong pins), and the three files must be of the same version. The
channels (`release`, `beta`, `dev`) are explained on that page and in
[updates.md](updates.md).

## Check the files

The page shows the SHA-256 of every file:

```sh
sha256sum boot-ebus-v5-*.bin openebus-ebus-v5-*.bin otadata-empty.bin
```

The firmware is also signed, and the adapter checks the signature itself, so
a damaged or foreign image is not trusted. To check it yourself, with a
public key from [`firmware/keys`](../firmware/keys/README.md) (a release key
for `release` and `beta` images, the dev key for `dev`):

```sh
openebus image verify --trust firmware/keys/<key>.pub.pem openebus-ebus-v5-*.bin
```

## Put the chip into download mode

`esptool` resets the chip into its ROM bootloader by itself where the board
allows it:

- over a **USB-UART bridge** that has DTR and RTS wired to reset and the boot
  pin (most development boards);
- over the chip's **built-in USB** (ESP32-C3, C5 and C6 have one): `esptool`
  resets over USB, and the port disappears and reappears while it does.

If it cannot reach the chip (a new board, one without auto-reset), do it by
hand. The boot pin (**GPIO9** on the C3 and C6, GPIO28 on the C5; the button
`BOOT`) is read only when the chip **powers up or is reset**:

1. Disconnect the adapter from the eBUS, so nothing else powers it.
2. **Hold the button**, plug in the USB cable (or, on a board with `RESET`,
   press `RESET` once while holding it), then release the button.
3. Run the flash command within a few seconds.

On the C3 the chip then stays in download mode until it loses power, even
after the reset at the end of the flash: **unplug and replug USB after the
install**. On the eBUS Adapter Shield v5 the button is on the board.

## Flash with esptool

Install it with `pip install esptool` (or your distribution's package). We
tested 4.7 with the C3 and C6; the C5 needs a version that supports it. The
serial port is `/dev/ttyUSB0` or `/dev/ttyACM0` on Linux (your user must be in
the group `dialout`, or `uucp` on Arch), `/dev/cu.usbmodem*` or
`/dev/cu.usbserial*` on macOS, `COM3` and so on on Windows. `--chip` is
`esp32c3`, `esp32c6` or `esp32c5`; the download page shows the right command
for each row:

```sh
esptool --chip esp32c3 --port /dev/ttyUSB0 write_flash \
  0x0 boot-ebus-v5-0.1.0.bin \
  0x10000 openebus-ebus-v5-0.1.0-release.bin \
  0x200000 otadata-empty.bin
```

`esptool` writes the three files, checks the hash of each and resets the chip
(`--after hard-reset` is the default; use `--after no_reset` to reset it
yourself).

For a **clean install** that also removes the old settings (WiFi, password,
leftovers of another firmware), erase the whole flash first:
`esptool --chip esp32c3 --port /dev/ttyUSB0 erase_flash`. The web flasher
does the same when you tick "Erase device".

With `espflash` (what `tools/flash.sh` uses) the same three writes are:

```sh
espflash write-bin --chip esp32c3 --after no-reset 0x0 boot-ebus-v5-0.1.0.bin
espflash write-bin --chip esp32c3 --after no-reset 0x10000 openebus-ebus-v5-0.1.0-release.bin
espflash write-bin --chip esp32c3 0x200000 otadata-empty.bin
```

## After the flash

Open the serial port with any terminal program and any baud rate (`picocom
/dev/ttyUSB0`, `screen`, PuTTY): the [serial console](adapter.md#serial-console)
works from boot on. Without a saved network the adapter opens the setup
access point `openebus-XXXXXX`. On the console:

```text
openebus> status
openebus> wifi "My Network" "my pass phrase"
```

`wifi` saves the network and restarts; `status` then shows the address. Open
`http://<address>/`, set a password, and continue with
[getting-started.md](getting-started.md#3-connect-to-the-bus).

On a board that has both a USB-UART bridge and the chip's own USB port (for
example the ESP32-C6-DevKitC-1), the console is on the **native USB port**;
the bridge only shows the bootloader's output.

## Problems

| Symptom | Likely cause |
|---|---|
| `Failed to connect to ESP32...: No serial data received` | not in download mode (see above), a charge-only cable, a wrong port, or another program (a terminal, ModemManager) holds the port |
| `Permission denied` on the port | add your user to `dialout` (or `uucp`) and log in again |
| the log stops after the bootloader, no firmware output | the chip is still in download mode: unplug and replug USB. Or the image is of another chip |
| the adapter starts the old firmware after the flash | `otadata-empty.bin` was not written: an earlier update had switched to `ota_1` |
| `status` shows the signature as `untrusted` | the image is signed by a key the firmware itself does not list, see [firmware-signing.md](firmware-signing.md) |
| the settings are gone | the flash was erased (`erase_flash`, or "Erase device" in the web flasher) |

If a later update fails, the adapter falls back to the previous slot only if
the firmware that installed it supports the rollback
([updates.md](updates.md#rollback)); keep USB access in mind.
