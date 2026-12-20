# Architecture

This document explains how openebus is put together: the parts, how data
flows between them, and the design decisions behind them. For using the
system, see [getting-started.md](getting-started.md) and
[adapter.md](adapter.md); for building and changing it,
[development.md](development.md).

## Overview

openebus has three runtime parts:

- the **adapter**: an ESP32 board on the eBUS running the openebus firmware.
  It decodes all bus traffic, can send as an eBUS master, and offers a
  WebSocket API and a web interface over WiFi;
- **host programs** that connect to the adapter: the `openebus` command line
  tool and `openebus-daemon`, built on the Rust host library `openebus`;
- **consumers** of the daemon: browsers (web UI), InfluxDB/Grafana, an MQTT
  broker and Home Assistant.

```mermaid
flowchart LR
    subgraph heating["Heating system"]
        dev1["Heat pump / boiler"]
        dev2["Controller"]
        dev3["Mixer module"]
    end
    bus(["eBUS (2 wires, 2400 Bd)"])
    dev1 --- bus
    dev2 --- bus
    dev3 --- bus

    subgraph adapter["openebus adapter (ESP32)"]
        fw["Firmware<br/>decoding, eBUS master,<br/>WebSocket API, web UI"]
    end
    bus --- fw

    subgraph host["Host (Linux server, Raspberry Pi, ...)"]
        daemon["openebus-daemon<br/>decoding with device definitions,<br/>API, web UI, plugins"]
        cli["openebus CLI"]
    end
    fw <-- "WebSocket (JSON) over WiFi" --> daemon
    fw <-- "WebSocket" --> cli

    browser1["Browser"] -- "HTTP" --> fw
    browser2["Browser"] -- "HTTP / SSE" --> daemon
    daemon --> influx[("InfluxDB")]
    daemon --> mqtt["MQTT broker"] --> ha["Home Assistant"]
    influx --> grafana["Grafana"]
```

The split is deliberate:

- The **adapter** handles everything that is timing-critical or
  bus-specific: framing the byte stream into telegrams, CRC checks,
  arbitration with microsecond timing, acknowledgements and retries. Clients
  never see raw bytes or timing; they get complete, checked telegrams and send
  complete requests.
- The **host** handles everything that needs knowledge about devices (what
  the bytes of a telegram mean), storage and integration. That knowledge
  changes often and is large, so it stays where memory and updates are cheap.

## Repository layout and crate dependencies

| Crate / directory | Role | `no_std` | Runs on |
|---|---|---|---|
| `ebus-protocol` | eBUS layer 2: symbols, CRC-8, escaping, telegram decoding and encoding, master state machine | yes, no alloc | adapter and host |
| `openebus-api` | WebSocket message types (serde) | yes, alloc | adapter and host |
| `openebus-device` | all firmware logic that does not touch hardware: bus driver, arbitration timing, API handling, HTTP, OTA, settings, status, password and sessions, owner keys, device definitions and decoded values, console, LEDs, and the HAL traits | yes, alloc | adapter; tested on the host |
| `firmware` | Embassy application: interrupts, UART/GPIO, WiFi, flash, tasks | yes | adapter |
| `firmware-ui` | the adapter's web interface (Svelte 5, TypeScript, Vite) | – | browser, embedded in the firmware |
| `openebus` | host library: `Adapter` trait, WebSocket client, `RawDecoder` | no (tokio) | host |
| `openebus-cli` | command line tool `openebus` | no | host |
| `ebus-decode` | decoding of telegram data into named values with TOML definitions | no | host |
| `definitions` | device definition library (TOML, one file per device type) | – | data |
| `openebus-sim` | host simulator of the adapter: the firmware's HTTP server, WebSocket API and state on a TCP port, over an in-memory HAL | no (tokio) | host; tests, web interface development |
| `openebus-daemon` | daemon with HTTP API, web UI and plugins (InfluxDB, MQTT, polling) | no | host |
| `hardware` | KiCad schematic sketches for own adapter designs | – | – |

```mermaid
flowchart BT
    proto["ebus-protocol"]
    api["openebus-api"] --> proto
    device["openebus-device"] --> api
    device --> proto
    fw["firmware"] --> device
    fwui["firmware-ui"] -. "embedded by build.rs" .-> fw

    lib["openebus (host library)"] --> api
    lib --> proto
    cli["openebus-cli"] --> lib
    decode["ebus-decode"] --> proto
    daemon["openebus-daemon"] --> lib
    daemon --> decode
    defs[("definitions/")] -. "read at runtime" .-> daemon
```

The cargo workspace in the repository root contains all host-side crates.
`firmware/` is excluded because it builds for the ESP32 target with its own
toolchain configuration; it uses the shared crates by path.

## Design principles

**Sans-IO cores.** The protocol (`ebus_protocol::Master`, `Framer`,
`decode_frame`) and the firmware logic (`openebus_device::driver::Driver`)
are state machines without I/O, clocks or allocation of hardware. They take
inputs (a received byte with its timestamp, a request, a timer tick) and
return actions (send a byte, arm arbitration, publish a message). The firmware
is a thin layer that feeds them from interrupts and executes their actions.
This makes the hard parts testable on a PC with exact, reproducible timing:
`cargo test` runs the master against scripted bus traffic, collisions and
timeouts included.

**Hardware-independent firmware.** Everything that does not need registers or
the network stack lives in `openebus-device`, which is `no_std` + alloc and
tested on the host. The `firmware` crate only adds interrupts, peripherals,
WiFi, flash and task wiring. Boards are described in one file each
(`firmware/src/board/`), so new hardware needs no change to the application.

**Hardware abstraction layer.** What the device logic needs from the hardware
is a set of small traits in `openebus-device::hal`: `Storage` (typed
persistent key-value store, keys are the `hal::Key` enum), `Clock`, `Random`,
`Crypto` (optional hardware PBKDF2), `Button`, `DefsFlash` (the flash
partition `defs` of the downloaded device definitions: erase, write, and
reading in place as `&'static [u8]` that the library borrows from, with the
soundness rules in its documentation; `Storage` has text, number and byte
values, the CA certificate of MQTT is the one byte value); `Hal` is all of
them. `Network` is separate (a connection is opened per check, download or
MQTT session and holds buffers, so it is `&mut`): `connect` takes a `Dial` (host
name or address, port, the timeouts, and `Tls`: off, TLS 1.3 without checking
the server, or TLS 1.3 checked against a CA certificate), resolves, connects
and returns a stream that is `embedded-io-async` `Read + Write` and a
`Duplex`: `split` lends a reading and a writing half that are used at the
same time, and `close` ends it in an orderly way (dropping it aborts). The
halves are what keeps a TLS session intact: one future only reads and is never
cancelled, so a record is never abandoned halfway, while another only writes
(the MQTT client polls both together; the updater uses the stream in turns and
needs no split). The stack is hardware, DNS and the connect timeouts live
inside it, and so does the certificate check (`firmware/src/tls.rs`). State
such as the settings (`config::Settings`), the password and sessions
(`auth::Login`), the owner keys (`ownerkeys::Store`), the installed device
definitions (`defs::Store`) and the device bindings and decoded values
(`values::Store`) lives in const-constructible structs in the device crate;
their methods take the HAL as a parameter. So do the automatic updates
(`updates::Updater`: settings, check, download into the OTA slot, catalog and
definition downloads, the scheduled task and the status): the build's
constants come in as a `updates::Config`, and what only the device knows
(the OTA slot as an `ota::OtaSink`, the running image and its trial, the
migration of the partition table, restarting) through the `updates::Host`
trait and a `Ctx` of the stores. And the MQTT client (`mqtt::Client`:
settings and CA certificate in the storage, the status, the session with the
last will, the publishing of the values with their discovery, reconnect and
backoff): only the build's name and version for the discovery messages
(`mqtt::Config`) and the adapter's MAC address for the client id come in
from outside. The firmware supplies only the ESP32
implementation (`firmware/src/hal.rs`: NVS, system timer, RNG, SHA
accelerator, button, the mapped `defs` partition, the TCP/TLS `Net`) and the
`static` instances with thin wrappers and tasks (`firmware/src/updates.rs`,
`firmware/src/mqtt.rs`).
The WebSocket session (`ws`: framing, the session loop, the idle close check,
the session limit, the time of the last send, `execute` of a command) is
generic over `server::Connection` too, and reaches the rest through two
small traits: `ws::Bus` (the eBUS: a subscription to the events with lag
reporting and a mailbox for the results of one connection, as one
`BusSession`; posting a send request; broadcasting; the signal) and
`ws::Host` (login, settings, clock), which the generic `device::Device`
implements. The firmware implements `Bus` with
the embassy channels of `bus.rs`, which keeps the interrupt and driver
parts (`firmware/src/ws.rs` is only that wiring); the simulator with tokio
channels. The log is a byte source in the same way: `ringlog::dump` writes
a ring buffer to any connection (`GET /api/log`), over the RTC-RAM ring on
the firmware and over a captured ring in the simulator.
`hal::mem` is a RAM implementation (feature `mem`) for host tests and the
simulator, with a `MemNet` that answers canned HTTP responses, or acts as an
MQTT broker (it answers CONNECT and records what the client wrote), and a
`MemSlot` as the OTA slot; its `defs` partition hands out a slice per image and
panics if something would change what it handed out.

**Safe by default.** Sending is off after installation, the default master
address is `ff` (lowest priority), the TX pin is left unconfigured until
sending is enabled, and enabling sending is checked on the live bus before it
is saved (see [Transmit safety](#transmit-safety)).

**One protocol for all clients.** The WebSocket API is the only interface to
the bus. The CLI, the daemon and the adapter's own web interface all use it.

## The adapter firmware

### Tasks and interrupts

The firmware runs on [Embassy](https://embassy.dev/) with esp-hal and
esp-rtos. Two interrupts handle the bus; everything else is async tasks.

```mermaid
flowchart TB
    subgraph isr["Interrupts"]
        edge["GPIO edge on RX pin<br/>timestamps the start bit of each byte"]
        uart["UART RX (highest priority, in RAM)<br/>reads bytes; at a SYN with<br/>arbitration armed: busy-waits and<br/>writes the address on time"]
    end

    rxch[["RX channel (64)"]]
    reqch[["REQUESTS channel (8)"]]
    events[["EVENTS pub/sub (16 messages, 8 subscribers)"]]

    edge --> uart
    uart --> rxch

    subgraph tasks["Async tasks"]
        bus["bus::run<br/>runs the Driver"]
        http["http::server x 8<br/>HTTP workers; a WebSocket session<br/>keeps its worker"]
        console["console::run<br/>USB serial console"]
        leds["leds::run"]
        netlog["netlog::server<br/>log on TCP 3333"]
        mainloop["main<br/>WiFi setup, boot confirmation,<br/>status line every minute"]
    end

    rxch --> bus
    reqch --> bus
    bus --> events
    events --> http
    http --> reqch
    bus -- "Arm / Send" --> uart
```

- The **UART receive interrupt** runs at the highest priority from RAM. For
  every byte it records the time of the start edge (from the GPIO interrupt)
  and passes `Input::Byte { byte, at }` to the bus task. When arbitration is
  armed and the byte is a `SYN`, it computes the send time with
  `openebus_device::timing::plan`, busy-waits until then, and writes the
  master address. This is the only place where microseconds matter.
- The **bus task** owns the `Driver`. It feeds it received bytes, requests
  from API clients, timer ticks and settings changes, and carries out its
  outputs: send bytes, arm or cancel arbitration, connect the TX pin, save
  settings, publish messages to the API connections.
- **HTTP workers** (8) serve the web interface, the HTTP API and WebSocket
  sessions. A WebSocket session occupies its worker while connected, so 8 is
  also the number of simultaneous clients.
- The **console** reads the USB serial port; the **log server** sends the log
  to TCP clients on port 3333; the **LED task** shows bus and network activity
  and errors.

### The bus driver

`openebus_device::driver::Driver` combines:

- the **framer** (`ebus_protocol::Framer`), which collects bytes between two
  `SYN` symbols into a frame;
- **decoding** (`ebus_protocol::decode_frame`), which turns a frame into a
  telegram (or an error) and recognises unanswered and rejected commands;
- the **master** (`ebus_protocol::Master`), which sends one request at a time:
  arbitration, lockout counter, waiting for ACK/NAK, repeats, reading the
  slave response and acknowledging it;
- the **request queue** of API requests;
- **signal detection**: the bus has a signal when `SYN` symbols arrive
  steadily (5 within a second), and loses it after 1 s without one;
- the **transmit check** (below).

```mermaid
stateDiagram-v2
    direction LR
    [*] --> Idle
    Idle --> Armed: request queued,<br/>lockout counter 0
    Armed --> Arbitrating: SYN received,<br/>address sent on time
    Arbitrating --> Armed: lost to another master<br/>(retries left)
    Arbitrating --> Sending: won (echo = own address)
    Sending --> WaitAck: command sent
    WaitAck --> Sending: NAK (one repeat)
    WaitAck --> WaitResponse: ACK, master-slave
    WaitAck --> Done: ACK, master-master
    Sending --> Done: broadcast sent
    WaitResponse --> Done: response ok, ACK sent
    Done --> Idle: SYN sent, lockout counter set
    Arbitrating --> Done: retries used up (error)
    WaitAck --> Done: timeout / second NAK (error)
```

Every byte the adapter sends comes back as echo, because the bus is a single
shared line. The master compares each echo with what it sent; a difference is
a collision. Telegrams sent by the adapter itself are decoded from the echo
like any other telegram and appear in the telegram stream.

### Arbitration timing

Several masters may start sending after the same `SYN`. The eBUS
specification requires the address to start 4300 to 4360 µs after the start
edge of the `SYN` (§6.3, §10.8). The adapter meets this as follows:

```mermaid
sequenceDiagram
    participant Bus
    participant GPIO as GPIO edge interrupt
    participant UART as UART RX interrupt
    participant Driver as bus task (Driver)

    Driver->>UART: Arm(address)
    Bus->>GPIO: start edge of SYN (t0)
    GPIO->>GPIO: remember t0
    Bus->>UART: SYN complete (about 4.2 ms after t0)
    UART->>UART: plan(t0): send at t0 + 4300 µs - advance
    UART->>Bus: write address (busy-wait until then)
    UART->>Driver: ArbitrationSent, then the echo
    Bus->>UART: echo: own address or a lower one
    UART->>Driver: Byte(echo)
    Driver->>Driver: won if echo equals own address
```

`ARBITRATION_ADVANCE_US` in the board file compensates the delays of the
transceiver and UART. The status page shows the measured delay between the
`SYN` start edge and the echo of the own address; on the v5 board it is
4321 µs with an advance of 0.

### Transmit safety

A wrong TX polarity in a board file would hold the bus at LOW and stop all
communication in the heating system. The firmware guards against this in
three steps:

```mermaid
flowchart TD
    boot["Boot"] --> rest{"TX pin at the transmitter-off level?<br/>(read as input, no pull)"}
    rest -- no --> notx["TX pin never connected;<br/>sending unavailable, log says why"]
    rest -- yes --> wait["TX pin unconfigured<br/>(as after reset)"]
    wait --> en{"sending enabled<br/>and bus signal stable?"}
    en -- no --> wait
    en -- yes --> attach["connect TX pin to the UART"]
    attach --> check{"SYN within 0.5 s?"}
    check -- yes --> saved["sending confirmed and saved"]
    check -- no --> off["sending switched off and saved;<br/>restart releases the pin"]
```

Enabling sending through the API only takes effect permanently after the
check passed; until then a restart switches it off again.

### Network side

- **WiFi**: a patched copy of esp-hal-wifimanager connects to the saved
  network or opens the setup access point `openebus-XXXXXX` with a captive
  portal. The network is stored in NVS.
- **HTTP**: own minimal HTTP/1.1 server. `openebus_device::http` parses and
  routes, `openebus_device::server` answers every request (password,
  bodies, errors) through the `Platform` trait. The layers, from the
  outside in: **server** (routes and answers, tested against a fake
  `Platform`) -> **`Platform`** -> **`device::Device`** (the one
  implementation of `Platform`, of `ws::Host` and of the updater's
  `updates::Host`: it calls the state structs `config::Settings`,
  `auth::Login`, `ownerkeys::Store`, `defs::Store`, `values::Store`,
  `updates::Updater`, `mqtt::Client`, `ws::State`, bundled as
  `device::Parts`, and maps their errors to the server's) -> **state**
  (const-constructible structs whose methods take the HAL) -> **HAL**
  (`hal::Hal`: storage, clock, random, crypto, button, `defs` flash,
  network). What differs between devices is the small `device::Board` trait
  (plus `BoardConn` for what writes to the connection): identity and
  statistics for the status, WiFi, the factory reset's hardware part,
  restart, the firmware slot and upload, the trial and rollback, the
  button's confirmation, the bus of the WebSocket sessions, the log and the
  web interface files. `firmware/src/http.rs` implements it for `EspBoard`
  (and accepts the connections, the OTA upload); the simulator implements it
  on its `Sim`. Its host tests run every route against a fake `Platform`, and
  `device::Device` against `hal::mem` and a fake `Board`. Static files of the
  web interface
  are embedded gzipped by `firmware/build.rs`.
- **WebSocket**: `edge-ws` for framing; the session in
  `openebus_device::ws` (message handling in `openebus_device::api`), on the
  `ws::Bus` that `firmware/src/ws.rs` implements with `bus.rs`. Each session
  subscribes to the `EVENTS` channel; a client that is too slow loses
  messages (reported as `missed`) instead of blocking the bus.
- **OTA**: `POST /update` streams the image into the inactive app slot,
  checks its CRC-32 and its signature, and activates it. A new firmware is on
  trial: it confirms itself after 60 s with WiFi and an eBUS signal (each
  only if it was there before the update), and rolls back by itself if that
  has not happened 5 minutes after boot or it restarts before (see
  [updates.md](updates.md#rollback)). Images carry signed build
  metadata and up to three RSA-3072 signatures (ESP32 Secure Boot V2 format): see
  [firmware-signing.md](firmware-signing.md). After boot the firmware
  verifies its own image in flash (`openebus_device::selfcheck`, task in
  `firmware/src/image.rs`) and reports the signers in the status.
- **Settings**: eBUS settings, the password key (PBKDF2), the owner's
  signing keys, device bindings, MQTT and update settings live in NVS, next
  to the WiFi settings.

### Flash layout (4 MB)

| Partition | Offset | Size | Content |
|---|---|---|---|
| bootloader, partition table | 0x0 | | |
| `nvs` | 0x9000 | 24 KB | WiFi network and all other settings (see above) |
| `ota_0` | 0x10000 | 1920 KB | app slot 1 |
| `ota_1` | 0x1F0000 | 1920 KB | app slot 2 |
| `otadata` | 0x3D0000 | 8 KB | which slot boots |
| `defs` | 0x3D2000 | 184 KB | downloaded device definitions (data, subtype `undefined`, found by name) |

The firmware with the embedded web interface is about 1.57 MB (OTA slots
are 1.88 MB each); device definitions are not built in but downloaded into
`defs` ([definitions.md](definitions.md)). Adapters with the older table
(slots of 1984 KB, `otadata` at 0x200000, no `defs`) are converted by the
firmware itself after an OTA update to it (see definitions.md, *Partition
table*).

## The host side

### Host library (`openebus`)

The library defines the `Adapter` trait, the interface applications program
against: a stream of events (telegrams, bus errors, signal changes) and,
optionally, sending.

```rust
pub trait Adapter: Send {
    fn describe(&self) -> String;
    fn next_event(&mut self) -> BoxFuture<'_, Result<Event, Error>>;
    fn send(&mut self, request: Request) -> BoxFuture<'_, Result<Option<Vec<u8>>, Error>>;
}
```

`Client` implements it for openebus adapters over the WebSocket API:

- it reads the `hello`, checks the protocol version, and logs in if a
  password is given;
- requests get an `id` and are matched with their `result`;
- a ping every 10 s and an idle timeout of 30 s detect a dead connection (an
  adapter that restarts or loses WiFi sends no close).

`RawDecoder` turns a stream of raw bus bytes into the same events, for other
adapter implementations that deliver raw bytes.

### openebus-daemon

```mermaid
flowchart LR
    adapter["openebus adapter"] <-- WebSocket --> bustask

    subgraph daemon["openebus-daemon (one tokio runtime)"]
        bustask["Bus task<br/>owns the adapter connection,<br/>reconnects (1 s .. 60 s),<br/>decodes each telegram once"]
        state["API state<br/>latest values, recent telegrams,<br/>counters, status"]
        sse[["event broadcast"]]
        pbus[["plugin broadcast<br/>(queue per plugin)"]]
        web["HTTP API + web UI (axum)<br/>/api/v1/..., SSE /api/v1/events"]
        influx["influxdb plugin"]
        mqtt["mqtt plugin"]
        poll["poll plugin"]

        bustask --> state
        bustask --> sse --> web
        bustask --> pbus
        pbus --> influx
        pbus --> mqtt
        pbus --> poll
        web -- "send request" --> bustask
        poll -- "send request" --> bustask
        state --> web
    end

    defs[("definitions.toml +<br/>device library")] --> bustask
    web <--> browser["Browser / CLI"]
    influx --> idb[("InfluxDB")]
    mqtt --> broker["MQTT broker"]
```

- The **bus task** owns the only connection to the adapter. It decodes every
  telegram once with `ebus-decode` and hands the result to the API state, the
  event stream and the plugins. Send requests from the API and the poll plugin
  come in through a channel, so sending works while collecting continues.
- **Plugins** run in their own tasks and receive events in order through a
  broadcast channel. A plugin that falls behind loses the oldest events
  (counted as dropped); it never slows down the bus task or the others.
- The **web server** (axum) serves the REST API, server-sent events and the
  embedded web UI. Every route needs a permission (`read`, `send`);
  anonymous requests get the configured default, users log in with HTTP Basic
  authentication and Argon2-hashed passwords.

### Decoding with device definitions

`ebus-decode` maps telegrams to named values with TOML definitions:

```mermaid
flowchart LR
    t["Telegram<br/>src dst pb sb data response"] --> match{"match"}
    inst["Installation file<br/>(address → device type)"] --> match
    lib["Device library<br/>wolf/cha.toml, standard/ebus.toml, ..."] --> match
    match -- "message" --> fields["fields at offsets<br/>with data types"]
    match -- "register set" --> reg["key from request,<br/>value from response"]
    fields --> values["named values per device<br/>with unit, label, category"]
    reg --> values
```

The installation file binds device types from the library to bus addresses.
Messages are matched by command (and optionally addresses and leading data
bytes); register sets handle the common pattern where one command reads many
values selected by a register number. See [FORMAT.md](../definitions/FORMAT.md).

## Data model of the API

The same telegram travels through all layers with little change:

| Layer | Type | Content |
|---|---|---|
| bus | bytes | `SYN`, escaped bytes, CRCs, ACK/NAK |
| `ebus-protocol` | `Telegram` | src, dst, pb, sb, data, response, unanswered, rejected |
| WebSocket | `{"type":"telegram", ...}` | the same in hex, plus a timestamp (ms since adapter start) |
| host library | `openebus::Telegram` | the same, with the host's wall clock time |
| daemon | `TelegramEvent` | the telegram plus its decoded values |

Bus errors (bytes between two `SYN`s that do not form a valid telegram) are
passed on as `bus_error` events with the raw bytes.
