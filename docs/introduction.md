# openebus documentation

openebus connects your heating system's eBUS to your network: firmware for
ESP32-based eBUS adapters that receives every telegram, decodes it into
named values and publishes them, plus optional software for a computer in
your network.

```mermaid
flowchart LR
    heating["Heating system<br/>heat pump, controller, ..."] --- bus(["eBUS"])
    bus --- adapter["openebus adapter<br/>(ESP32 + firmware)"]
    adapter -- "MQTT" --> ha["Home Assistant"]
    adapter <-- "WiFi" --> daemon["openebus-daemon<br/>(optional)"]
    daemon --> influx[("InfluxDB / Grafana")]
```

## Where to start

- **New to openebus:** [Getting started](getting-started.md) takes you from
  an adapter fresh out of the box to the first telegrams and values.
- **Home Assistant:** [Home Assistant without a server](home-assistant.md):
  the adapter publishes the values over MQTT by itself.
- **New to the eBUS:** [eBUS basics](ebus-basics.md) explains the bus and
  how to read a telegram.
- **Questions:** [Questions and answers](faq.md).

## What is in this book

| Chapter | For |
|---|---|
| [Getting started](getting-started.md) | installing, WiFi, connecting to the bus, the first values |
| [Home Assistant without a server](home-assistant.md) | values over MQTT straight from the adapter |
| [Flashing by hand](manual-flashing.md) | installing without the web installer: files, offsets, download mode |
| [The adapter](adapter.md) | web interface, LEDs, button, console, password, sending, updates, troubleshooting |
| [Automatic updates](updates.md) | channels, the update server, rollback |
| [Signed firmware](firmware-signing.md) | why images are signed, your own keys, Secure Boot |
| [openebus-daemon](../openebus-daemon/README.md) | the daemon: configuration, InfluxDB, MQTT, polling, web UI |
| [Device definitions](../definitions/FORMAT.md) | how values are decoded; writing definitions for your devices |
| [Device library](../definitions/README.md) | the devices openebus knows |
| [Definitions on the adapter](definitions.md) | how the adapter downloads and keeps device definitions |
| [eBUS basics](ebus-basics.md) | how the bus works |
| [Questions and answers](faq.md) | hardware, safety, updates, the project |
| [Selling devices](selling-devices.md) | what the licence asks of anyone selling hardware with openebus |

The installer, the firmware files and a 3D view of the enclosure are on the
[project's website](https://bseibold.github.io/openebus/). Developers find
the source, the architecture and the build instructions
[on GitHub](https://github.com/bseibold/openebus), and the
[Rust API documentation](https://bseibold.github.io/openebus/rust/) on the
website.

## Safety first

- Sending is **off** after installation; the adapter only listens until you
  switch it on. Reading is harmless, writing registers changes the heating
  system's settings.
- The adapter has no HTTPS: set a password and use it in your own network
  only.
- Work on the heating system's wiring is at your own risk; follow the
  manufacturer's instructions.

openebus is free software under the GNU General Public License version 3
and not affiliated with any heating system manufacturer.
