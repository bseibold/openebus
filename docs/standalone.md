# Standalone adapter: values, MQTT and polling on the adapter

For users who want a simple setup without a host and without InfluxDB: the
adapter decodes the telegrams itself, keeps the latest values, publishes them
over MQTT (Home Assistant discovery) and polls values the bus does not carry
often enough. The host daemon (`openebus-daemon`) stays and is unchanged; both
use the same decoding code and definitions.

```mermaid
flowchart LR
    bus(["eBUS"]) --> drv["bus driver"] --> ev["EVENTS"]
    ev --> ws["WebSocket API<br/>(daemon, monitor)"]
    ev --> dec["decoder<br/>compiled-in definitions"] --> store["latest values"]
    store --> page["web page Values<br/>GET /api/values"]
    store --> mqtt["MQTT client"] --> broker["MQTT broker"] --> ha["Home Assistant"]
    poll["polling (step 3)"] -.-> drv
```

## Status

| Step | What | State |
|---|---|---|
| 1 | Decoder without `std`, compiled-in definitions, device bindings, values page, replay test | done |
| 2 | MQTT client, retained value topics, Home Assistant discovery | done (plain MQTT, no TLS yet) |
| 3 | Polling (read list as a setting) | open |

## Definitions on the adapter

- `ebus-decode` is `no_std` + alloc without its default feature `std`: the
  compiled form (`ebus_decode::table`) and decoding. `std` adds the TOML
  loader and the owned API the daemon uses (`Definitions`, `Decoded`);
  `codegen` writes a compiled library as Rust source.
- Strings and lists of the table are `Cow<'static, _>`: the host builds them
  owned from TOML, the firmware has them borrowed in a `static` (flash).
- Device files are compiled per device *type* (`Scope::Type`,
  `Message::device_type`); which type is at which address is given at decode
  time (`table::Device`). Register entries are looked up by address (`dst` in
  the installation file), then by the address's type, then for any address.
- `openebus-library` compiles the library at build time (`build.rs`): the
  general files of `openebus-library/adapter.toml` (`categories`,
  `standard/ebus`) and every device file of `definitions/<maker>/` as a type.
  A test checks that the generated table equals what the TOML loader builds.
- Unknown register keys are not stored on the adapter (no `unknown` pattern
  in `adapter.toml`): only defined values take memory.

Size (flash): the Wolf library (39 device files, 2218 register entries,
texts in English and German) adds about 430 KB; the image is 1.54 MB of the
1.94 MB app slot. To keep it small the generated code shares what device
variants have in common: equal field lists and label lists are one `static`
each, equal fields share one id, a text is one string (`en␟…␞de␟…`).
Further steps if more manufacturers are added:

- register sets with several commands (Wolf: reads `50 22` and writes
  `50 23`) share one entry list instead of one per command (about −150 KB);
- choose the device files at build time (e.g. `OPENEBUS_LIBRARY=wolf/*`);
- a string pool with 6-byte references instead of 12-byte `Cow`s.

## Values

- Bindings: `GET /api/devices`, `POST /api/devices` (password) with
  `[{"address": "08", "name": "heatpump", "type": "wolf/cha"}, ...]`; a name
  without type only names the address. Names: 1–32 characters `A-Z a-z 0-9 _
  -` (they will be MQTT topic levels). At most 16 devices. Saved in NVS
  (`oe_devices`, JSON); a change empties the store.
- `GET /api/library`: the device types (`name`, `title`, `description`).
- The decoder task reads the telegrams from `bus::EVENTS` (one more
  subscriber than API clients) and stores the latest value of every field:
  device, a reference to the field in the library, label index, time and
  value, in a `Vec` sorted by (device, field id), at most 600 values (more
  are counted as `dropped`). Names, units, labels and texts stay in flash.
- `GET /api/values?lang=de`: categories (titles in that language), devices,
  `count`, `dropped` and `values` (`device`, `name`, `value`, `unit`, `label`,
  `text`, `category`, `age_s`). It is streamed one value at a time (the end of
  the connection ends the body), so the heap holds one value's JSON at most.
- The web interface has a page *Values*: the bindings (editable after login)
  and the values by device and category.

Code: `ebus-decode/src/table.rs`, `openebus-library/`, `openebus-mqtt/`,
`openebus-device/src/mqtt.rs`, `firmware/src/mqtt.rs`,
`openebus-device/src/values.rs`, `firmware/src/values.rs`,
`firmware-ui/src/views/Values.svelte`, `firmware-ui/src/lib/values.ts`.

## MQTT

- Settings (`GET /api/mqtt`, `POST /api/mqtt`, both with the password,
  any subset of fields; the password is never returned, `"password": ""`
  removes it): `enabled`, `host` (name or IPv4), `port` (1883), `username`,
  `password`, `base_topic` (`ebus`), `discovery` (on), `discovery_prefix`
  (`homeassistant`), `client_id` (empty: `openebus-<last 3 MAC bytes>`).
  Saved as JSON in NVS (`oe_mqtt`); a change reconnects at once. The status
  adds `state` (`off`, `connecting`, `connected`, `error`), `last_error`,
  `published` (messages since start) and `connected_s`. The web interface
  has an *MQTT* card under *Settings*.
- Topics, payloads and discovery messages are the daemon's
  (`openebus_mqtt::ha`, used by both): `<base>/<device>/<name>` (number or
  text), `<base>/<device>/<name>/label` (English label), `<base>/status`
  (`online`; `offline` as last will and before a clean disconnect),
  `<prefix>/sensor/ebus_<device>/<name>/config`. All retained.
- The client (`firmware/src/mqtt.rs`, packets: `openebus_mqtt::packet`) is
  MQTT 3.1.1 over plain TCP, publish only, QoS 0: over a working TCP
  connection the messages arrive, and after every (re)connect all values
  and discovery messages are published again, so no acknowledgements are
  kept. Changed values are taken from the store (a changed/discovered flag
  per value) once a second. Keep-alive 60 s (ping after 30 s without
  sending; a broker silent for 90 s counts as lost). Reconnects after 1, 2,
  4, … 60 s; a connection that was up starts again at 1 s.
- Differences to the daemon: a field with labels always uses the label
  topic as Home Assistant state (the daemon decides per value), and unknown
  register keys are not published (not stored on the adapter).
- No TLS yet: the traffic, the broker password included, is unencrypted on
  the network. MQTT over TLS can reuse the TLS client of the updates (heap
  about 20 KB while connected).

Tested on the XIAO with the replay build against a local mosquitto with
user and password: discovery and values arrive, changed values only on
change, label topics, wrong password (`broker refused: not authorized`),
broker restart (reconnect, everything published again).

## Testing without a bus

`--features test-replay` (never in normal builds) publishes a fixed list of
telegrams (Wolf CHA register reads at `08`, a date/time broadcast) every 2 s
as if they came from the bus; the outside temperature changes every round:

```sh
CARGO_ARGS="--features test-replay" tools/ota-update.sh <adapter>
curl -u :<password> -X POST -H 'Content-Type: application/json' \
  -d '[{"address":"08","name":"heatpump","type":"wolf/cha"}]' http://<adapter>/api/devices
curl 'http://<adapter>/api/values?lang=de'
```

## Next steps

- **MQTT over TLS** (optional).
- **Polling**: the read list as a setting; requests into the bus driver's
  queue, paced as the daemon's poll plugin; the scheduling shared with it.
