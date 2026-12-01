# openebus-daemon

Collects the telegrams on the heating system's eBUS, decodes them with the
device definitions and serves the values in an HTTP API and a web UI
(current values, live bus monitor, sending). Plugins do the rest: the
`influxdb` plugin stores the values in InfluxDB 1.x, the `mqtt` plugin
publishes them to an MQTT broker with Home Assistant discovery.

Part of the openebus workspace: uses the host library (`../openebus`),
`ebus-decode` and the device library (`../definitions`), and talks to an
openebus adapter over its WebSocket API.

## Use

The binaries land in the workspace's `target/release/` (`../target/release`
from here). The configuration lives outside the repository, e.g. in
`~/.config/openebus-daemon/`:

```sh
make build                                         # web UI (needs Node 20+), then cargo build --release
mkdir -p ~/.config/openebus-daemon && cd ~/.config/openebus-daemon
cp <repo>/openebus-daemon/openebus-daemon.example.toml openebus-daemon.toml       # adapt
cp <repo>/openebus-daemon/definitions.example.toml definitions.toml       # your devices; set `library`
openebus-daemon check-config          # configuration, definitions, plugin settings
openebus-daemon run                   # the daemon, API + UI on http://127.0.0.1:8090/
openebus-daemon monitor               # show telegrams + decoded values, nothing else
openebus-daemon decode "3008502203cc0c00 / 025300"
openebus-daemon send --user admin 08 07 04   # through the running daemon
openebus-daemon wolf-read --user admin 08 12 # Wolf register read (50 22)
openebus-daemon wolf-write --user admin 35 388 24   # Wolf register write (50 23), read back
openebus-daemon set-time --user admin        # 07 01 to the controller, then check its clock
openebus-daemon hash-password         # for an [[api.user]]
```

(`openebus-daemon` is `<repo>/target/release/openebus-daemon`; it reads
`openebus-daemon.toml` from the current directory unless `-c` says otherwise.)

`send`, `wolf-*` and `set-time` go through the running daemon's API
(password from `OPENEBUS_DAEMON_PASSWORD` or asked for); with `--direct` they
open their own adapter connection instead (stop the daemon first).

The InfluxDB work outside the daemon is a separate tool, using the settings
of the `influxdb` plugin in `openebus-daemon.toml`:

```sh
ebus-influx-tools redecode --replace   # decode the stored raw telegrams again
ebus-influx-tools correlate            # suggest meanings for reg_* values
```

`openebus-daemon.service` is a systemd user unit template (installation: see the
comments in it; logs: `journalctl --user -u openebus-daemon`). Plugin passwords go into
`~/.config/openebus-daemon/env` (e.g. `EBUS_MQTT_PASSWORD=...`, chmod 600), which
the unit loads. Log level: `RUST_LOG=debug`.

## Plugins

`[[plugin]]` entries in `openebus-daemon.toml` (`name`, optional `id`,
`enabled`, and the plugin's settings in `[plugin.config]`). The bus task
decodes every telegram once and hands it to all plugins; each runs in its
own task and gets the telegrams in order. A plugin that falls behind by more
than `plugin_queue` events (default 10000) loses the oldest ones; they are
counted as dropped. A plugin that cannot start is marked failed and the
daemon keeps running; an unreachable database or broker is not a failure,
the plugins keep retrying. State, status text, event and drop counts: System page of the web
UI, `GET /api/v1/plugins`.

| Plugin | |
|---|---|
| `influxdb` | values to InfluxDB 1.x (see below), optionally every telegram undecoded, adapter statistics |
| `mqtt` | values to MQTT, with Home Assistant discovery; publish only |
| `poll` | reads values the bus does not carry often enough; listening first |

### mqtt

All topics retained:

| Topic | |
|---|---|
| `ebus/<device>/<name>` | the value (number or text), published when it changes |
| `ebus/<device>/<name>/label` | its label (e.g. `Heating mode` for an operating mode), where defined |
| `ebus/status` | `online` / `offline` (also the last will) |
| `homeassistant/sensor/ebus_<device>/<name>/config` | Home Assistant discovery |

Home Assistant gets one device per eBUS device (`eBUS heatpump`, …) with an
entity per named value: units and device classes from the definitions,
`kWh` counters as `total_increasing` (energy dashboard), labelled values as
text. Unknown registers (`reg_*`) and the categories in
`discovery_exclude_categories` (default `unknown`, `duplicates`) get no
entity; `diagnostic_categories` (default `device`, `settings`, `secondary`)
are marked diagnostic. After a reconnect everything is published again.

The broker needs an account, e.g. for Mosquitto:
`sudo mosquitto_passwd /etc/mosquitto/pwfile ebus` and a reload.

The adapter can publish to MQTT by itself too, with the same topics and
discovery messages ([standalone.md](../docs/standalone.md#mqtt)). Do not let
both publish to one broker under the same base topic: they would write the
same topics and Home Assistant ids, and when one of them goes offline its
last will (`ebus/status` = `offline`) makes the entities of the other
unavailable too. Use one of them, or a different `base_topic` for each
(the topic is `base_topic` in `[plugin.config]` here, and in the adapter's
MQTT settings).

### poll

Reads values that are not on the bus often enough, e.g. settings the
controller never asks for. Listening comes first: a configured value is only
read when no matching telegram, from any sender, was seen for its
`interval`. Answers arrive like any other telegram, so they are decoded and
reach the web UI and the other plugins. A Wolf register (`register = …`)
is read with `50 22` and counts as seen whenever someone reads it, whatever
checksum byte they send; other requests (`pb`, `sb`, `data`) must match
exactly. Register writes (`50 23`) are refused.

After a start the plugin listens for `startup_delay` seconds (default 300),
then reads what was not seen, the longest overdue first. Pacing, so that
reads hardly add to the bus load (on a Wolf bus with about 1.2 telegrams/s
and 9 % load, one read takes about 70 ms):

- one request at a time, at least `gap` seconds apart (default 2, i.e.
  about 3.5 % extra load while catching up after a start, and nothing
  measurable otherwise); after failed reads (busy bus, collisions) the gap
  doubles per failure up to `max_gap` (default 30) and returns to `gap`
  after a success;
- a request waits for a pause of `quiet_ms` (default 250) without traffic,
  so it does not land between a telegram and its follow-up (at most 10 s,
  then the adapter's arbitration takes care);
- the next read of a value is spread randomly by up to `jitter` (default
  0.1) of its interval, so that values read together once do not stay
  bunched;
- only while the adapter is connected and the bus has a signal; a failed
  value is tried again after `retry` seconds (default 60).

Status text: number of reads sent and failed.

## Adapter

`adapter = { kind = "openebus", url = "ws://<host>/ws" }`: an openebus
adapter. The daemon reconnects with back-off (1 s … 60 s) whenever the
connection drops (no message for 30 s counts as dropped, e.g. after the
adapter restarted). Sending needs sending enabled on the adapter.

## API and web UI

One port (`[api]`, default `127.0.0.1:8090`) serves the REST API under
`/api/v1`, the event stream and the web UI (built from `frontend/`, Svelte 5 +
TypeScript + Vite, embedded into the binary; without it `/` shows a note).

| Method | Path | Permission | |
|---|---|---|---|
| GET | `/api/v1/health` | read | adapter connection, bus signal, counters since start |
| GET | `/api/v1/values` | read | latest value of every decoded field, per device |
| GET | `/api/v1/plugins` | read | plugins: state, status, events, dropped, last error |
| GET | `/api/v1/telegrams?limit=` | read | recent telegrams with decoding |
| GET | `/api/v1/events` | read | server-sent events `telegram`, `status`, `resync` |
| GET | `/api/v1/me` | read | own user and permissions |
| POST | `/api/v1/send` | send | `{"dst":"08","pb":"07","sb":"04","data":""}` → `{"response":"…"}` |
| GET | `/api/v1/openapi.json` | read | API description |

Access control: every route needs a permission (`read`, `send`). Requests
without credentials get `[api] anonymous` (default: read); users
(`[[api.user]]`, password as Argon2 hash from `openebus-daemon hash-password`) log
in with HTTP Basic auth. Finer rules can be added as further permissions.

**Security:** there is no TLS, and Basic auth sends the password with every
request. Keep the default `127.0.0.1` and use an SSH tunnel
(`ssh -L 8090:localhost:8090 host`), or put a reverse proxy with TLS in front
(nginx, Caddy, …) and forward `/api/v1/events` unbuffered.

UI development: `cd frontend && npm ci && npm run dev` (proxies `/api` to the
daemon on port 8090); `npm run check`, `npm test`; after API changes
`npm run gen:api` regenerates `src/lib/api/generated.ts`. `make check` runs all
checks.

## Data in InfluxDB (influxdb plugin)

| Measurement | Tags | Fields |
|---|---|---|
| one per device (`heatpump`, `heating_circuit`, `controller`, `system`, `addr_70`, …) | – | the decoded values; registers without a definition as `reg_<decimal number>` |
| `telegram` (if `raw = true`) | `src`, `dst`, `pb`, `sb` (hex) | `data`, `response` (hex) |
| `adapter` (every `stats_interval`) | – | `telegrams`, `decoded`, `unanswered`, `rejected`, `bus_errors` (per interval), `connected` |

Raw telegrams nobody acknowledged carry the field `unanswered = 1`, those the
receiver rejected (NAK) `rejected = 1`.

A value is written when it changes, otherwise every `interval` seconds
(default 300), so Grafana can use `fill(previous)`. Times are those of
reception on this host.

## Decoding again

With `raw = true`, all telegrams are in `raw_database`; `ebus-influx-tools
redecode` decodes
them again with the current definitions (`--from`/`--to` limit the range,
`--replace` first deletes the decoded values of that range, so renamed or
removed values disappear).

## Finding meanings

`ebus-influx-tools correlate` compares unknown values (default: all `reg_*` fields; or name them
as `measurement.field`) with the measurements in `references.toml` (next to
the configuration; e.g. temperature sensors, a weather station, a power
meter; format in `references.example.toml`) and all named eBUS values, over
the last `--days` (default 30) in `--bucket`-minute means, trying time shifts
up to `--max-lag` minutes. For each it shows the best matches with the
correlation r and `reference ≈ factor · x + offset`, which gives the factor
for the definitions.

## Definitions

The installation's `definitions.toml` uses the `ebus-decode` format
(guide: [../definitions/FORMAT.md](../definitions/FORMAT.md); reference:
`../ebus-decode/src/lib.rs`; example:
`definitions.example.toml`). It only binds device types of the library
`../definitions` (one file per device, a folder per manufacturer) to the bus
addresses of the installation; what the telegrams of a device mean is in its
library file. Meanings marked "guess" are not verified. After changing a
definition, restart the daemon (`systemctl --user restart openebus-daemon`) and
run `ebus-influx-tools redecode --replace` to apply it to the history.
