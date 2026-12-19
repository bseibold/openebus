# openebus

**Open-source eBUS stack in Rust: adapter firmware, host library, and a
daemon that turns your heating system's bus traffic into data you can use.**

Many heating systems (boilers, heat pumps, controllers, mixer and solar
modules) talk to each other over the **eBUS**, a simple two-wire bus. With an
adapter on that bus you can watch what they say (temperatures, operating
modes, energy counters, error codes) and, carefully, ask them for more.

openebus gives you:

- **Firmware for ESP32-based eBUS adapters** that decodes all bus traffic,
  sends as a polite eBUS master, and offers a WebSocket API and a web
  interface over WiFi. No USB cable or host computer needed at the heating
  system.
- **A host library and command line tool** to watch telegrams and send
  requests from any computer in your network.
- **openebus-daemon**, which decodes telegrams into named values with a
  library of device definitions, shows them in a web UI, stores them in
  InfluxDB, and publishes them to MQTT with Home Assistant discovery.

```mermaid
flowchart LR
    heating["Heating system<br/>heat pump, controller, ..."] --- bus(["eBUS"])
    bus --- adapter["openebus adapter<br/>(ESP32 + firmware)"]
    adapter <-- "WiFi<br/>WebSocket API" --> daemon["openebus-daemon"]
    adapter <-- "WiFi" --> cli["openebus CLI"]
    daemon --> ui["Web UI"]
    daemon --> influx[("InfluxDB / Grafana")]
    daemon --> mqtt["MQTT / Home Assistant"]
```

## Features

**Adapter firmware**

- Receives and checks every telegram: CRC, escaping, ACK/NAK, repeats;
  reports unanswered and rejected commands and bus errors with their raw bytes.
- Full eBUS master: arbitration with microsecond timing in an interrupt,
  lockout counter, retries, slave responses.
- Safe by default: **sending is off** after installation, the transmitter
  is checked on the live bus before sending is saved as enabled, and the
  default address `ff` yields to every other device.
- WiFi setup through an access point with captive portal, or the USB serial
  console.
- Web interface: status, live bus monitor, settings, firmware updates
  (English and German).
- Over-the-air updates, optional password protection, network log, status
  LEDs.

**Host side**

- Rust library with an `Adapter` trait and an async WebSocket client.
- Command line tool `openebus` (monitor, send, settings).
- `openebus-daemon`: decoding with TOML device definitions, REST API with
  live event stream, web UI, plugins for InfluxDB, MQTT/Home Assistant and
  polling of values the bus does not carry on its own.
- Device library: standard eBUS messages and Wolf heat pumps, boilers,
  controllers and modules.

## Quick start

You need an ESP32-C3 eBUS adapter (currently the **eBUS Adapter Shield v5**)
and a USB cable for the first flash. Flash it from a desktop browser with
Web Serial (Chrome, Edge or another Chromium browser, Firefox 151 or newer)
with the **[web flasher](https://bseibold.github.io/openebus/install/)**, or
build it yourself with Rust:

```sh
rustup target add riscv32imc-unknown-none-elf
cargo install espflash --locked
cd firmware && cargo run --release        # flash once over USB (signed with the test key)
```

Then join the adapter's access point `openebus-XXXXXX` to set up WiFi, open
`http://<adapter>/`, set a password, and connect the adapter to the bus.
Watch the traffic:

```sh
cargo run --release -p openebus-cli -- <adapter> monitor
```

The full walk-through, including the daemon, is in
**[docs/getting-started.md](docs/getting-started.md)**.

## Documentation

The project's website, **[bseibold.github.io/openebus](https://bseibold.github.io/openebus/)**,
has the installer, the firmware downloads, the user documentation as one
book with search ([/docs](https://bseibold.github.io/openebus/docs/)), a 3D
view of the Raspberry Pi Zero enclosure and the
[Rust API documentation](https://bseibold.github.io/openebus/rust/). The
developer documentation below is read here on GitHub.

| Document | For |
|---|---|
| [Getting started](docs/getting-started.md) | from flashing to values in InfluxDB or Home Assistant |
| [Home Assistant without a server](docs/home-assistant.md) | values over MQTT straight from the adapter |
| [Questions and answers](docs/faq.md) | hardware, safety, updates, the project |
| [eBUS basics](docs/ebus-basics.md) | how the bus works, how to read a telegram |
| [Flashing by hand](docs/manual-flashing.md) | esptool and the [download page](https://bseibold.github.io/openebus/downloads/): files, offsets, download mode |
| [The adapter](docs/adapter.md) | web interface, console, LEDs, password, sending, updates, troubleshooting |
| [Adapter API](docs/websocket-api.md) | WebSocket and HTTP API reference |
| [Automatic updates](docs/updates.md) | update server, channels, checks before installing, rollback |
| [Signed firmware](docs/firmware-signing.md) | signatures, own keys, Secure Boot |
| [Standalone adapter](docs/standalone.md) | values, MQTT and polling on the adapter without a host |
| [openebus-daemon](openebus-daemon/README.md) | configuration, plugins, HTTP API, InfluxDB, MQTT |
| [Device definitions](https://github.com/bseibold/openebus-definitions/blob/main/FORMAT.md) | how decoding works, writing and testing definitions (in [openebus-definitions](https://github.com/bseibold/openebus-definitions)) |
| [Architecture](docs/architecture.md) | components, data flow, firmware internals, design decisions |
| [Development](docs/development.md) | building, testing, adding a board, open points |
| [Releases](docs/releases.md) | CI, reproducible builds, release keys and signing |
| [Selling devices](docs/selling-devices.md) | what the GPL asks of anyone selling hardware with openebus |
| [Definitions library](https://github.com/bseibold/openebus-definitions#readme) | covered devices, Wolf protocol details |
| [Definitions on the adapter](docs/definitions.md) | downloading, uploading, signing, releases |
| [Hardware](hardware/README.md) | schematic sketches for own adapter designs |

## Repository layout

| Path | What | Runs on |
|---|---|---|
| `ebus-protocol/` | eBUS layer 2: symbols, CRC, escaping, telegram decoding and encoding, master state machine. `no_std`, no dependencies. | adapter and host |
| `openebus-api/` | WebSocket protocol messages, shared by firmware and host. | adapter and host |
| `openebus-device/` | Hardware-independent firmware logic: bus driver, arbitration timing, API, HTTP, OTA, settings, status. Tested on the host. | adapter |
| `firmware/` | Embassy application for the ESP32: interrupts, UART, WiFi, flash; board support in `src/board/`. | adapter |
| `firmware-ui/` | The adapter's web interface (Svelte 5, TypeScript, Vite), embedded into the firmware. | browser |
| `openebus/` | Host library: `Adapter` trait, WebSocket client. | host |
| `openebus-cli/` | Command line tool `openebus`; `openebus image ...` signs and checks firmware images offline ([docs](docs/firmware-signing.md#the-command-line-tool)). | host |
| `ebus-decode/` | Decoding of telegram data into named values with TOML definitions. | host |
| `openebus-library/` | The adapter's built-in definitions (`base/`: standard eBUS messages, categories) as a definition image. The device definitions are in [openebus-definitions](https://github.com/bseibold/openebus-definitions), released on their own. | adapter |
| `testdata/` | A frozen copy of a few device definitions for the tests. | – |
| `openebus-daemon/` | Daemon: decoding, REST API, web UI, plugins (InfluxDB, MQTT, polling). | host |
| `hardware/` | KiCad sketches for own adapter hardware (not built yet). | – |
| `tools/` | `ota-update.sh`: build, sign and upload firmware over WiFi. | host |

`cargo test` in the repository root runs all host-side tests, including the
firmware logic. The firmware itself builds in `firmware/` for the ESP32
target.

## Status

openebus runs on a real installation (Wolf heat pump with controller and
mixer module) around the clock: receiving, sending, polling, InfluxDB and
MQTT. Supported adapter hardware is currently the eBUS Adapter Shield v5
(ESP32-C3). Board files for the C6 Shield, C6 Stick and C5 Shield exist but
are **untested** (no hardware; [development.md](docs/development.md#boards));
other ESP32 boards need a board file
([development.md](docs/development.md#adding-a-board)). Own hardware designs
in `hardware/` are untested sketches.

Things to be aware of:

- **No TLS on the adapter.** The web interface, the CLI and the daemon log
  in with a challenge, so the password itself is not sent, but whoever
  can read or change the traffic can use the session. Use the adapter in
  your own network only. Without a password, anyone in your network can
  change settings and, once sending is enabled, send on the bus.
- **Sending can affect your heating system.** Reading is harmless; writing
  registers changes settings. Know what a command does before sending it.
- **A failed update rolls back** (the firmware does it, see
  [updates.md](docs/updates.md#rollback)), but only for updates installed by
  a firmware that has the rollback (from 2026-11-28 on): an update from an
  older firmware has no trial. Keep USB access in mind when testing new
  firmware.

## License

Copyright (C) 2026 the openebus contributors (see the git history).

All of openebus (software, firmware, hardware designs and device
definitions) is licensed under the GNU General Public License version 3
(GPL-3.0-only), see `LICENSE`. Contributions are accepted under the same
licence, with a sign-off ([CONTRIBUTING.md](CONTRIBUTING.md)).

Selling devices with openebus installed is allowed; the buyers then have
the right to the source and to install modified firmware on their device,
so a device must not be locked to its seller's firmware. See
[docs/selling-devices.md](docs/selling-devices.md).

The Wolf device definitions in `definitions/wolf/` are derived from the
parameter data published by the ism7mqtt project
(https://github.com/zivillian/ism7mqtt, GPL-3.0), an unofficial client for
Wolf's ISM7 gateway; see `definitions/README.md`.

openebus is not affiliated with any heating system manufacturer. Names of
manufacturers and devices are used only to describe compatibility.
