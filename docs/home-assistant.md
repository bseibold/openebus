# Home Assistant without a server

The adapter can decode the telegrams itself and publish the values to an
MQTT broker, with Home Assistant's MQTT discovery: the values show up in
Home Assistant as sensors, grouped by device, without a computer running
openebus software. Everything is set up in the adapter's web interface.

```mermaid
flowchart LR
    bus(["eBUS"]) --> adapter["openebus adapter<br/>decodes, keeps the latest values"]
    adapter -- "MQTT" --> broker["MQTT broker<br/>(e.g. Mosquitto)"] --> ha["Home Assistant"]
```

What the adapter alone cannot do (yet): ask the heating system for values it
does not send by itself (polling), keep a history, or use your own device
definitions. For those, run [openebus-daemon](../openebus-daemon/README.md)
on a computer in your network; see the end of this page.

## What you need

- An adapter with the openebus firmware, in your WiFi, with a password,
  connected to the bus: steps 1 to 4 of [getting-started.md](getting-started.md).
- An MQTT broker. In Home Assistant the simplest is the **Mosquitto broker**
  add-on (Settings → Add-ons), with a Home Assistant user for the adapter.
- Home Assistant's **MQTT** integration, connected to that broker (Home
  Assistant offers it by itself once the add-on runs).

## 1. Tell the adapter which devices are on the bus

The adapter decodes a device's telegrams with the definitions of its
*type*, so it has to know which type is at which bus address. Open the
adapter's web interface (`http://<adapter>/`), log in and go to **Values**.
Under **Devices**, add one row per device:

| Field | What to enter |
|---|---|
| Address | the device's bus address, two hex digits (for example `08`) |
| Name | a short name of your choice, 1 to 32 letters, digits, `_` or `-` (for example `heatpump`); it becomes part of the MQTT topics and of the device name in Home Assistant |
| Type | the device type from the library; "(name only)" names the address without decoding its own messages |

Save. The values start anew and appear as the devices' telegrams pass on
the bus; the general eBUS messages (for example the outside temperature
many controllers broadcast) are decoded without any binding.

**Finding the addresses.** Open **Monitor** and watch for a minute: each
line shows source and destination address. Destinations that answer (a
response after the `/`) are slaves, such as the heat pump or a mixer
module. The manual of the heating system often lists the addresses too.
[ebus-basics.md](ebus-basics.md#masters-slaves-and-addresses) explains the
addressing; [ebus-basics.md](ebus-basics.md#example) how to read a line.

At most 16 devices and 600 values are kept; the Values page says when its
memory is full.

## 2. Switch on MQTT

In the web interface go to **Settings → MQTT**:

| Setting | Value |
|---|---|
| Publish to an MQTT broker | on |
| Broker host | the broker's host name or IP address (with the add-on: the address of Home Assistant) |
| Port | 1883 (8883 is usual with TLS) |
| User name, Password | the broker account for the adapter |
| Base topic | `ebus` (change it only if another openebus publishes to the same broker) |
| Home Assistant discovery | on |
| Discovery prefix | `homeassistant` (Home Assistant's default) |
| Client ID | leave empty: `openebus-` and the end of the adapter's MAC address |

Save. The card shows the connection state: **Connected** and the number of
messages published. On an error it shows the reason (wrong address, login
refused, ...).

**TLS.** With *Encrypt with TLS* the connection to the broker is encrypted.
To also check that the adapter talks to the right broker, paste the
certificate of the certificate authority that issued the broker's
certificate (for Let's Encrypt: ISRG Root X1); without it the connection is
encrypted, but the broker is not verified. Without TLS, the values travel
unencrypted in your network.

## 3. In Home Assistant

The adapter sends a discovery message for every value it has seen, so the
sensors appear by themselves under **Settings → Devices & services →
MQTT**: one device per bound bus device, named "eBUS" and its name (for
example *eBUS Heatpump*), with one sensor per value. Temperatures,
energies and other values with a known unit get the matching device class,
so Home Assistant shows them with history graphs and can use energy
counters in its energy dashboard. Settings and device information are
marked as diagnostic entities.

New values appear as soon as their telegrams first pass on the bus. A value
that the heating system sends only rarely may take a while.

## Topics

For your own automations or other MQTT clients, all retained:

| Topic | Payload |
|---|---|
| `ebus/<device>/<name>` | the value: a number, or a text |
| `ebus/<device>/<name>/label` | for values with named states: the state's English name |
| `ebus/status` | `online`, or `offline` when the adapter disconnects |
| `homeassistant/sensor/ebus_<device>/<name>/config` | the discovery message |

## Together with openebus-daemon

The daemon can publish to MQTT as well, with the same topics and the same
Home Assistant ids. If both publish to one broker, give one of them another
base topic, or switch one of them off: otherwise they overwrite each other's
values, and one's `offline` message makes the other's sensors unavailable.

A common setup: the adapter publishes to Home Assistant, and the daemon
stores everything in InfluxDB and polls the values the bus does not carry
by itself. See [openebus-daemon](../openebus-daemon/README.md).

## Troubleshooting

| Symptom | Check |
|---|---|
| MQTT card says error | the reason it shows; host, port, user name and password; with TLS the CA certificate |
| Connected, but no sensors in Home Assistant | Home Assistant discovery on, prefix `homeassistant`; the MQTT integration in Home Assistant uses the same broker |
| Values page stays empty | the devices are bound to the right addresses and types; telegrams arrive on the Monitor page |
| Some values never appear | not every value is on the bus regularly; the daemon's `poll` plugin can ask for them |
| Sensors become unavailable now and then | the adapter lost the connection (WiFi, restart); it reconnects and publishes everything again |
