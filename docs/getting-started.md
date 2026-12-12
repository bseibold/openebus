# Getting started

From an adapter fresh out of the box to values in a web UI, InfluxDB or
Home Assistant. Read [ebus-basics.md](ebus-basics.md) first if the eBUS is
new to you.

```mermaid
flowchart LR
    s1["1. Flash the<br/>firmware (USB)"] --> s2["2. Join WiFi"] --> s3["3. Connect<br/>to the bus"] --> s4["4. Watch<br/>telegrams"] --> s5["5. Run the<br/>daemon"] --> s6["6. Optional:<br/>enable sending"]
```

## What you need

- A supported adapter: currently the **eBUS Adapter Shield v5** (ESP32-C3).
  The C6 Shield, C6 Stick and C5 Shield have untested board files
  ([development.md](development.md#boards)). Other ESP32 boards can be added
  with a board file, see
  [development.md](development.md#adding-a-board).
- A USB cable for the first flash, and for the web flasher a desktop browser
  with Web Serial (Chrome, Edge or another Chromium browser, Firefox 151 or
  newer);
  or, to build it yourself, [Rust](https://rustup.rs/) (1.95 or newer).
- [Node.js](https://nodejs.org/) 20 or newer, to build the web interfaces
  (optional: without it, the firmware and daemon still build, but without UI).
- For the daemon: a Linux machine that is always on (a server, a Raspberry
  Pi, ...). InfluxDB 1.x and an MQTT broker are optional.

## 1. Flash the firmware

Once per adapter, over USB. The easiest way is the **web flasher**:
<https://bseibold.github.io/openebus/install/> in a desktop browser with Web Serial
(see above). Choose the board and the channel (`release`, `beta` for
pre-releases, or `dev` for the newest untested changes),
select the adapter's serial port, done: the installer switches the chip into
download mode by itself. Only if it cannot reach the chip (a new or broken
board), disconnect it from the eBUS and hold the button while plugging in
the USB cable (the chip reads it only when it powers up). The C3 keeps that
download mode across the installer's reset until it loses power, so replug
it after such an install. It installs the signed release
images; the adapter then fetches later updates from the same site if you
switch on automatic updates.

To flash the published files yourself (no Web Serial, scripts), see
[manual-flashing.md](manual-flashing.md). To build it yourself instead:

```sh
rustup target add riscv32imc-unknown-none-elf
cargo install espflash --locked

git clone --recurse-submodules https://github.com/bseibold/openebus.git
cd openebus/firmware
cargo run --release
```

`cargo run` builds the firmware (including the web interface), writes the
bootloader, partition table and app, and then shows the log. You should see a
line like

```text
openebus-firmware 0.2.0 (a1b2c3d4, committed 20261122-163212) on eBUS Adapter Shield v5 (ESP32-C3), flash 4096 KB
```

All later updates go over WiFi (see [adapter.md](adapter.md#firmware-updates)).

## 2. Join your WiFi

**With the web flasher:** right after the install it offers *Connect to
Wi-Fi* with the networks the adapter sees (Improv Wi-Fi over USB) and then
shows the adapter's address. (If you had to hold the button to install,
unplug and replug the adapter first and click the install button again:
see below.)

**Otherwise:** without a saved network, the adapter opens an open access point named
**`openebus-XXXXXX`** (the last six hex digits of its MAC address).

1. Connect a phone or laptop to it. The setup page opens by itself
   (otherwise go to http://192.168.4.1).
2. Pick your network and enter its password.
3. The adapter saves it, restarts and joins your network. Its host name is
   `openebus-XXXXXX` as well; find its IP address in your router.

Alternatively, while it is still on USB, type on the serial console (any
terminal program, any baud rate):

```text
wifi "My Network" my-wifi-password
```

Open `http://<adapter>/` in a browser: the status page should show WiFi
connected and "no bus signal" (red LED blinking) until the bus is connected.

**Set a password now** (Settings → Password, or `password <new password>` on
the console). Without it, anyone in your network can change settings, send on
the bus once sending is enabled, and install firmware.

## 3. Connect to the bus

Connect the adapter's bus terminals to the two eBUS wires of the heating
system. Work on the heating system's wiring is at your own risk; follow the
manufacturer's instructions.

Sending is **off** after installation, so the adapter only listens. Within a
second, the status page should show **bus signal present**, the blue LED
flickers with bus activity, and the red LED stops blinking.

## 4. Watch the telegrams

In the web interface, the **Monitor** page shows every telegram live.
On the command line:

```sh
cargo run --release -p openebus-cli -- <adapter> monitor
```

```text
connected: eBUS Adapter Shield v5 (ESP32-C3) (firmware 0.2.0 (...))
15:24:02.311 3008502203cc0c00 / 025300
15:24:02.452 10fe070009...
```

Each line is the time (UTC), then source, destination, primary and secondary
command, the data length and data, and after `/` the slave response (length
and data). See [ebus-basics.md](ebus-basics.md#example) for how to read it.

(With `cargo install --path openebus-cli` the tool is available as `openebus`.)

You now see raw telegrams. To turn them into named values (temperatures,
operating modes, energy counters), run the daemon with the definitions for
your devices.

## 5. Run openebus-daemon

```sh
cd openebus-daemon
make build              # web UI, then cargo build --release
```

The binary is `target/release/openebus-daemon` in the repository root. Its
configuration lives outside the repository:

```sh
mkdir -p ~/.config/openebus-daemon && cd ~/.config/openebus-daemon
cp <repo>/openebus-daemon/openebus-daemon.example.toml openebus-daemon.toml
cp <repo>/openebus-daemon/definitions.example.toml definitions.toml
```

Edit the two files:

- `openebus-daemon.toml`: the adapter URL
  (`adapter = { kind = "openebus", url = "ws://openebus-xxxxxx/ws" }`) and the
  plugins you want (InfluxDB, MQTT, polling); disable the others with
  `enabled = false`.
- `definitions.toml`: `library` pointing to `<repo>/definitions`, and which
  device type is at which address. To find the addresses, look at the
  monitor: the destination addresses of telegrams that get a response are
  slaves. A `07 04` (identification) request to an address tells you the
  manufacturer and device.

Then check and start:

```sh
openebus-daemon check-config
openebus-daemon monitor         # telegrams with decoded values, nothing stored
openebus-daemon run             # web UI on http://127.0.0.1:8090/
```

To run it as a service, install the systemd user unit
`openebus-daemon/openebus-daemon.service` (instructions in its comments).

See [openebus-daemon/README.md](../openebus-daemon/README.md) for plugins, the
HTTP API, InfluxDB and Home Assistant.

## 6. Optional: enable sending

Sending is needed to read values the heating system does not exchange by
itself (with the daemon's `poll` plugin), to set the controller's clock, or
to send commands by hand. Enable it only when the adapter receives cleanly.

```sh
export OPENEBUS_PASSWORD=...           # the adapter password, if set
openebus <adapter> config --tx on
openebus <adapter> send 08 07 04       # identification of the device at 08
```

or in the web interface under Settings → eBUS. The adapter connects its
transmitter, checks that the bus keeps working, and only then saves the
setting. See [adapter.md](adapter.md#sending).

## Troubleshooting

| Symptom | Check |
|---|---|
| No access point after flashing | The log on USB (`cargo run --release` or `espflash monitor`) shows the WiFi state. |
| Red LED keeps blinking with bus connected | Wiring; the status page and log say what is wrong (no WiFi, no bus signal, failed transmit check). |
| Bus signal present, but many bus errors | Loose contact; the monitor shows the raw bytes of each error. A few per hour are normal (collisions). |
| Daemon logs "connection lost" | Adapter restarted or WiFi weak; the daemon reconnects by itself. The adapter's status page shows its uptime and WiFi signal. |
| Values missing in the daemon | Not every value is on the bus regularly; `openebus-daemon monitor` shows which telegrams arrive and whether they are decoded. Use the `poll` plugin for the rest. |
