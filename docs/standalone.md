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
    ev --> dec["decoder<br/>built-in + downloaded definitions"] --> store["latest values"]
    store --> page["web page Values<br/>GET /api/values"]
    store --> mqtt["MQTT client"] --> broker["MQTT broker"] --> ha["Home Assistant"]
    poll["polling (step 3)"] -.-> drv
```

## Status

| Step | What | State |
|---|---|---|
| 1 | Decoder without `std`, compiled-in definitions, device bindings, values page, replay test | done |
| 1b | Device definitions downloaded per type into the `defs` partition ([definitions.md](definitions.md)) | done |
| 2 | MQTT client, retained value topics, Home Assistant discovery | done (with TLS) |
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
- `openebus-library` compiles at build time (`build.rs`) the general files
  of `openebus-library/adapter.toml` (`categories`, `standard/ebus`) as
  `BASE`, which the firmware has built in, and the catalog of device types
  (`CATALOG`: name, title, description). The device types themselves are
  downloaded ([definitions.md](definitions.md)). With the feature `full`
  (default, not in the firmware) it also builds every device file of
  `definitions/<maker>/` into one table (`LIBRARY`); a test checks that it
  equals what the TOML loader builds.
- Unknown register keys are not stored on the adapter (no `unknown` pattern
  in `adapter.toml`): only defined values take memory.

Size (flash): the Wolf library (39 device files, 2075 register entries,
texts in English and German) took about 175 KB compiled in (389 KB before
the steps below); now the device types are downloaded instead and take
4–48 KB each in `defs`. The compiled form shares what device variants have
in common:

- register fields are relative to their register set (`Field::read_in`
  with the set's part and base), so the commands of a register (Wolf: reads
  `50 22`, writes `50 23`) share one entry list, and a register has one
  field id whichever command carries it;
- entries are grouped by scope and device (`EntryGroup`): an entry is only
  key and fields (14 bytes on the ESP32-C3);
- equal field lists, label lists, entry lists and group lists are one
  `static` each; equal fields share one id;
- a text is one string in the fixed language order `table::LANGUAGES`
  (`en`, `de`): `Outside temperature␞Außentemperatur`;
- strings and lists are `table::Str` and `table::List`: a pointer and a
  length (8 bytes; the top bit of the length marks an owned one) instead of
  a 12-byte `Cow`; the factor is a fraction (`Factor`, 8 bytes instead of an
  8-byte aligned `f64`): a field is 60 bytes (80 before).

Further steps if more manufacturers are added:

- choose the device files at build time (e.g. `OPENEBUS_LIBRARY=wolf/*`);
- a string pool with 4-byte references instead of the 8-byte `Str`s (a
  field to ~44 bytes, ~17 KB for the Wolf library), at the cost of every
  string access going through the library.

## Values

- Bindings: `GET /api/devices`, `POST /api/devices` (password) with
  `[{"address": "08", "name": "heatpump", "type": "wolf/cha"}, ...]`; a name
  without type only names the address. Names: 1–32 characters `A-Z a-z 0-9 _
  -` (they will be MQTT topic levels). At most 16 devices. Saved in NVS
  (`oe_devices`, JSON); a change empties the store. A type of the catalog
  that is not installed is accepted and downloaded; the device has no type
  until it is there.
- `GET /api/library`: the device types (`name`, `title`, `description`,
  `installed`).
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
  removes it): `enabled`, `host` (name or IPv4), `port` (1883), `tls`
  (off), `ca_cert` (write only: a CA certificate in PEM, `""` removes it),
  `username`,
  `password`, `base_topic` (`ebus`), `discovery` (on), `discovery_prefix`
  (`homeassistant`), `client_id` (empty: `openebus-<last 3 MAC bytes>`).
  Saved as JSON in NVS (`oe_mqtt`, the CA certificate as DER in
  `oe_mqtt_ca`); a change reconnects at once (saving unchanged settings
  keeps the connection). The status adds `ca_fingerprint` (SHA-256 of the
  stored CA certificate, as `openssl x509 -noout -fingerprint -sha256`
  prints it),
  adds `state` (`off`, `connecting`, `connected`, `error`), `last_error`,
  `published` (messages since start) and `connected_s`. The web interface
  has an *MQTT* card under *Settings*.
- Topics, payloads and discovery messages are the daemon's
  (`openebus_mqtt::ha`, used by both): `<base>/<device>/<name>` (number or
  text), `<base>/<device>/<name>/label` (English label), `<base>/status`
  (`online`; `offline` as last will and before a clean disconnect),
  `<prefix>/sensor/ebus_<device>/<name>/config`. All retained. With a
  daemon publishing to the same broker, give the adapter another
  `base_topic`, or switch one of them off: under the same base topic they
  write the same topics and Home Assistant ids, and one's last will on
  `<base>/status` makes the other's entities unavailable.
- The client (`firmware/src/mqtt.rs`, packets: `openebus_mqtt::packet`) is
  MQTT 3.1.1 over TCP, or over TLS 1.3 with `tls`, publish only, QoS 0: over a working TCP
  connection the messages arrive, and after every (re)connect all values
  and discovery messages are published again, so no acknowledgements are
  kept. Changed values are taken from the store (a changed/discovered flag
  per value) once a second. Keep-alive 60 s (ping after 30 s without
  sending; a broker silent for 90 s counts as lost). Reconnects after 1, 2,
  4, … 60 s; a connection that was up starts again at 1 s.
- Differences to the daemon: a field with labels always uses the label
  topic as Home Assistant state (the daemon decides per value), and unknown
  register keys are not published (not stored on the adapter).
- Reading and writing run concurrently on the split connection (a TLS
  read cancelled halfway through a record would break the session).

### TLS

- TLS 1.3 only (embedded-tls, cipher suite AES-128-GCM-SHA256, key exchange
  P-256), shared with the update client (`firmware/src/tls.rs`). About 19 KB
  of heap while connected (the 16 KB record buffer).
- With a CA certificate the broker is checked (embedded-tls `CertVerifier`):
  the chain the broker sends must lead to the CA (the CA signed the topmost
  certificate sent), every certificate signed by the one above (ECDSA
  P-256/P-384, RSA), the handshake signed with the broker's key, and the
  host name in the certificate (CN or DNS SAN). The CA is the *issuer's*
  certificate, not the broker's own and not a chain; for Let's Encrypt ISRG
  Root X1 (RSA chains) or ISRG Root X2 (ECDSA chains).
- Not checked: validity dates (no clock), revocation, and the name when the
  host is an IP address (no SNI; the certificate's IP SANs are not parsed,
  so `firmware/patches/embedded-tls` skips the name check then, where
  upstream refuses every certificate). By IP address, use your own CA,
  which only issues for your broker; with a public CA connect by name.
- Without a CA certificate the connection is encrypted but the broker is not
  verified (an attacker in the network could pose as it and learn the
  password). The web interface warns.
- The certificate check is slow and blocks the thread-mode executor:
  about 0.6 s for an RSA chain, 5.5 s for an ECDSA chain with P-384
  signatures (two P-384 checks of 2.5 s each; software arithmetic). The
  eBUS protocol driver therefore runs in an interrupt-mode executor
  (`main.rs`, software interrupt 1, priority 1) above it; reception and
  arbitration were in interrupts already. HTTP, the WebSocket API and the
  decoder pause meanwhile (the decoder may miss telegrams, logged as
  lagged).
- Image size: TLS verification (P-384, RSA, X.509 parsing) adds about
  200 KB (the image is 1.62 MB of the 1.94 MB slot, with the compacted
  definitions).

Tested on an ESP32-C3 development board without eBUS hardware with the replay build against a local mosquitto with
user and password: discovery and values arrive, changed values only on
change, label topics, wrong password (`broker refused: not authorized`),
broker restart (reconnect, everything published again). TLS (mosquitto
2.0.22, `tls_version tlsv1.3`, by IP address): an ECDSA chain like Let's
Encrypt's (P-384 root and intermediate, P-256 broker key) and an RSA chain
(4096-bit root, 2048-bit intermediate and broker) verified with their
root; an unrelated CA and the CA of the other chain refused (`broker
certificate not accepted`); without CA connected (unverified); the plain
listener still works. Not tested: the name check (the test host's DNS name
resolved to a stale address first), and the driver under bus load during a
handshake (the test board has no bus).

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

Open items, including the TLS certificate plan: [todo.md](todo.md).

- **Polling**: the read list as a setting; requests into the bus driver's
  queue, paced as the daemon's poll plugin; the scheduling shared with it.
