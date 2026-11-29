# Selling devices with openebus

openebus is free software under the GNU General Public License version 3
(GPL-3.0-only, see `LICENSE`). You may build, sell and preinstall it on
hardware, including modified versions. In return the buyers of your devices
get the same freedom you had: to study, change and replace the software on
the device they own. This page says what that means in practice. It is a
summary, not legal advice; the licence text is what counts.

## What you have to provide

**The source code** of the firmware exactly as installed (section 6 of the
GPL): with the device, or a written offer valid for at least three years,
or, as long as you offer it, a download from the same place as the
firmware. If you changed openebus, that means your changed version, under
the same licence.

**The licence and the notices**: a copy of the GPL and the copyright
notices, and a note that the buyer may get the source.

**Installation Information** (section 6, "User Products"): an eBUS adapter
for a home heating system is a consumer product, so whoever sells it with
openebus installed must also give the buyer what they need to install and
run a *modified* version on that device: the methods, procedures and keys.
A device that only runs firmware its seller signed does not meet this
unless the buyer gets a working way around it.

## How openebus makes this easy

As shipped, openebus leaves the device open to its owner and protects it
against the network:

- **USB**: with Secure Boot off (the default) the owner can always flash any
  firmware over USB (`tools/flash.sh`, `espflash`).
- **Own signing keys**: the owner can add up to three signing keys of their
  own (Settings → "Your signing keys", confirmed with the button on the
  device); firmware signed with them installs over WiFi like official
  builds. See [firmware-signing.md](firmware-signing.md#owner-keys).
- **Any firmware over WiFi, with the button**: an upload that is not signed
  by a trusted key installs after a press of the button on the device.
- **Protection without lock-in**: changing the firmware over the network
  needs the password *and*, for anything not signed by a trusted key, the
  owner's hand on the device. A stolen password is not enough.

On the Shield v5 the firmware does not read the button yet (it shares its
pin with the bus LED, see [adapter.md](adapter.md#push-button)): there the
owner adds signing keys on the serial console (`owner-key add`), and
firmware not signed by a trusted key goes in over USB.

If you sell devices in this state and document these ways (a link to this
project's documentation is fine), the buyer has the Installation
Information.

## Secure Boot

The ESP32 chips can enforce Secure Boot: the boot ROM then runs only
firmware signed by keys whose digests are burned into the chip's eFuses,
permanently. That locks out the owner's own firmware unless the owner holds
one of those keys. openebus never burns eFuses itself
([firmware-signing.md](firmware-signing.md#secure-boot-on-the-chip-optional)).

- **Do not ship devices with Secure Boot enabled under your keys only.**
  Doing so without giving each buyer what they need to run modified
  firmware (for example the signing key for their device) does not comply
  with the GPL.
- Secure Boot is meant for owners who want it on their own device, with
  their own keys.
- A device with Secure Boot on says so on its status page, with the keys
  it accepts and a note on the buyer's rights, so a locked device can be
  recognised.

## Names

The GPL does not cover names. Please do not sell devices under the
openebus name if they are locked, or if their firmware differs from the
published openebus releases without saying so.
