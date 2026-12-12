# Questions and answers

## About openebus

### What is the eBUS?

A two-wire bus over which the devices of many heating systems talk to each
other: heat pumps, boilers, controllers, mixer and solar modules. It
carries temperatures, operating modes, counters and error codes, and
accepts commands. [ebus-basics.md](ebus-basics.md) explains how it works.

### What does openebus do?

It is the firmware of an ESP32-based adapter on that bus, plus optional
software for a computer in your network. The adapter receives and checks
every telegram, shows them in its web interface, decodes them into named
values and publishes them over MQTT (for Home Assistant). Sending on the
bus is possible once you switch it on. The optional `openebus-daemon` adds
a history in InfluxDB, polling and your own device definitions.

### Does it work with my heating system?

Every eBUS device's telegrams are received and shown, whoever made it. To
turn them into named values, openebus needs definitions for the device:
included are the standard eBUS messages (understood by devices of many
makers) and Wolf heat pumps, boilers, controllers and modules. For other
devices you see the raw telegrams and the standard messages; definitions
for them can be written in a text format
([definitions.md](../definitions/FORMAT.md)) and contributions are welcome.

### Do I need a server or a Raspberry Pi?

Not for Home Assistant: the adapter publishes the values to your MQTT broker
itself ([home-assistant.md](home-assistant.md)). For a history in
InfluxDB, for values the heating system does not send by itself (polling)
or for your own definitions, run `openebus-daemon` on a computer that is
always on ([openebus-daemon](../openebus-daemon/README.md)). For now it is
built from source with Rust.

### What does it cost?

openebus is free software (GPL-3.0). You need an adapter and a USB cable.

## Hardware

### Which adapter do I need?

The **eBUS Adapter Shield v5** (ESP32-C3) is supported and tested. Board
files for the C6 Shield, C6 Stick and C5 Shield exist, but have not been
tried on real hardware yet; reports are welcome. Other ESP32 boards need a
board file in the firmware.

### What about openebus' own hardware?

Open hardware designs are in progress: a *basic* adapter that is cheap to
order and easy to solder, a *plus* adapter that takes no power from the
bus, and both as Raspberry Pi Zero HATs, with 3D-printable enclosures
([3D view](https://bseibold.github.io/openebus/enclosure/)). None of them has
been built yet, so don't order boards based on them.

### How is the adapter connected?

Two wires from its bus terminal to the eBUS terminals of the heating
system, as your adapter's documentation shows. USB is needed for the first
installation; after that, updates and settings go over WiFi. Work on the heating system's wiring
is at your own risk; follow the manufacturer's instructions.

## Installation

### My browser cannot install the firmware

The installer needs Web Serial: Chrome, Edge or another Chromium-based
browser, or Firefox 151 or newer, on a desktop computer (not on phones), and
the page over HTTPS. Without it, download the files and flash them with
`esptool`: [manual-flashing.md](manual-flashing.md).

### The installer does not find the adapter

Use a USB *data* cable (some cables only charge). If it still cannot reach
the chip, disconnect the adapter from the bus, hold its button while
plugging in USB, and install again; afterwards unplug and replug it.
Details: [getting-started.md](getting-started.md#1-flash-the-firmware).

### Which channel should I choose?

**release** for normal use. **beta** also gets pre-releases, to try new
versions early. **dev** is built from every change that passes the
automatic tests: untested, for trying out the newest things. You can change
the channel later on the adapter's Update page.

## Everyday use

### Can openebus damage my heating system?

Listening cannot disturb the bus: with sending off the adapter does not
even connect its transmitter. Sending is off after installation. When you
switch it on, the adapter first checks on the live bus that the bus keeps
working, and its default address yields to every other device. What you
send is your responsibility: reading values is harmless, writing registers
changes the heating system's settings. Send only commands whose effect you
know. [adapter.md](adapter.md#sending) has the details.

### Is it secure?

Set a password: without one, anyone in your network can change settings,
send on the bus once sending is enabled, and install firmware. The adapter
has no HTTPS; the password itself is never sent (the login uses a
challenge), but someone who can read your network traffic could use a
session. So use it in your own network only, and don't make it reachable
from the internet. Firmware updates must be signed by a key the adapter
trusts. Details: [adapter.md](adapter.md#password).

### I forgot the password

Choose "Log in with the button" in the web interface and press the button
on the adapter within 60 seconds: that browser is logged in for 10 minutes
and can set a new password. Or type `password clear` on the serial console
(USB).

### My WiFi changed

Hold the adapter's button for 10 seconds (the red LED lights up) and
release it: the adapter forgets the network and opens its setup access
point `openebus-…` again. Or set the new network on the serial console:
`wifi "My Network" password`.

### How do updates work?

Over WiFi: on the adapter's Update page you either upload a file, or switch
on automatic updates, which fetch new versions of your channel from the
project's update server. Every image is signed; the adapter refuses images
it does not trust. A new version is on trial for its first minute: if it
loses WiFi or the bus signal, the adapter goes back to the previous version
by itself. [updates.md](updates.md) explains channels and rollback.

### Can I install my own build?

Yes. The adapter accepts an image you built yourself after a press of its
button, or without the press if you sign it with your own key
([firmware-signing.md](firmware-signing.md#owner-keys)).

### Some values never show up

Not every value is on the bus regularly: many are only sent when a device
asks for them. The adapter shows what passes on the bus; the daemon's
`poll` plugin asks for the rest (sending has to be on).

### In which languages is it?

The adapter's web interface and this site are in English and German; the
documentation is in English.

## The project

### Can I sell devices with openebus?

Yes. The buyers then have the right to the source and to install their own
firmware, so a device must not be locked to its seller's firmware:
[selling-devices.md](selling-devices.md).

### Where do I report a problem or ask a question?

On GitHub, in the project's issues:
<https://github.com/bseibold/openebus/issues>. Please include the adapter's
board, firmware version (Status page) and, for bus problems, a few lines
from the Monitor page.
