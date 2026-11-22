# openebus

Open-source eBUS stack in Rust: firmware for ESP32-based eBUS adapters
(starting with the eBUS Adapter Shield v5, ESP32-C3) and a host library.

- **eBUS master** in the firmware: arbitration, lockout counter, ACK/NAK and
  repeats, slave responses; plus decoding of all bus traffic.
- **WebSocket API** (`ws://<adapter>/ws`, JSON) for receiving telegrams and
  sending requests; Rust **host library** `openebus` and CLI on top of it.
- **Sending is off after installation** and has to be enabled explicitly.
- **WiFi** with setup via access point + captive portal (no USB needed on site),
  **status page**, **OTA updates**, debug log on TCP port 3333.

## Layout

| Path | What | Runs on |
|---|---|---|
| `ebus-protocol/` | eBUS layer 2: symbols, CRC-8, escaping, decoding, encoding, and the master state machine (sans-IO). `no_std`, no dependencies, no hardware. | anywhere: tested on the host |
| `openebus-api/` | Messages of the WebSocket protocol (serde, `no_std` + alloc), shared by firmware and host. | both |
| `openebus-device/` | Hardware-independent firmware logic (`no_std` + alloc): bus driver state machine, arbitration timing decision, API message handling, HTTP parsing and routing, OTA upload, settings, status page. | the adapter; tested on the host |
| `ebus-decode/` | Decoding of telegram data: eBUS data types and message definitions in TOML (messages, register sets), into named values per device. | host |
| `openebus/` | Host library: the `Adapter` interface (bus events, sending) that other adapter implementations can provide, `RawDecoder` for adapters that deliver raw bus bytes, and the async WebSocket client (tokio) as its implementation for openebus devices. | host |
| `openebus-cli/` | Command line tool `openebus` (monitor / send / config). | host |
| `openebus-daemon/` | Daemon for a host: decodes the telegrams with the device library, web UI and HTTP API, plugins for InfluxDB, MQTT (Home Assistant) and polling. See its README. | host |
| `firmware/` | Embassy application (esp-hal, esp-rtos): interrupts, UART/GPIO, network and flash glue around `openebus-device`; board support in `src/board/`. | the adapter |
| `firmware-ui/` | The adapter's web interface: Svelte 5 + TypeScript + Vite. `firmware/build.rs` embeds its build (`dist/`) gzipped. | the browser |
| `firmware/patches/esp-hal-wifimanager/` | Patched copy of [esp-hal-wifimanager](https://github.com/filipton/esp-hal-wifimanager) 0.6.7 (see below). | |
| `firmware/patches/esp-storage/` | Patched copy of [esp-storage](https://github.com/esp-rs/esp-hal) 0.10.0 (see below). | |
| `tools/ota-update.sh` | Build + upload a new firmware over WiFi. | host |

The top-level cargo workspace contains the host-side crates (`cargo test` in the
repository root runs all tests). `firmware/` is excluded from it and built on its
own, because it builds for the ESP target (`firmware/.cargo/config.toml`).

Spec section numbers (§) in the code refer to the eBUS specification
"Physikalische Schicht – OSI 1, Verbindungsschicht – OSI 2", V1.3.1.

## Prerequisites

```sh
rustup target add riscv32imc-unknown-none-elf   # ESP32-C3
cargo install espflash --locked
```

For the web interface, Node.js (npm). The firmware build (`firmware/build.rs`)
builds it: `npm ci` when `firmware-ui/node_modules` is missing, `npm run build`
when a source is newer than `firmware-ui/dist`. Without npm (or with
`OPENEBUS_SKIP_UI` set) the existing build is embedded; without any build, the
firmware shows a note at `http://<adapter>/` instead of the interface.

## Getting started

### 1. First flash (once, via USB)

```sh
cd firmware && cargo run --release
```

This writes bootloader, partition table (`firmware/partitions.csv`) and the
app, and shows the USB log. After that, USB is no longer needed.

### 2. WiFi setup

Without a saved (or reachable) network, the adapter opens the open access point
**`openebus-XXXXXX`** (last 6 hex digits of the MAC). Connect to it; the setup
page opens by itself (otherwise http://192.168.4.1). Pick your network, enter the
password, and the adapter saves it, reboots, and joins your network.

- If the saved network is unreachable at boot (e.g. router down), the access
  point comes up again and the adapter reboots after 10 minutes to retry.
- The DHCP hostname is also `openebus-XXXXXX`; the IP is shown in your router.
- Alternatively, use the serial console (below): `wifi <ssid> <password>`.

### Serial console

The USB serial port (any baud rate) takes commands, from boot on and also while
the setup access point is open:

| Command | Does |
|---|---|
| `status` | firmware, WiFi, password, bus counters |
| `wifi <ssid> [password]` | save a network and restart (`"..."` for spaces) |
| `wifi forget` | forget the network, restart into the setup access point |
| `password <new password>` | set the web interface password |
| `password clear` | remove it |
| `reboot` | restart |

The log is printed on the same port.

### 3. Remote use

| What | How |
|---|---|
| Web interface | http://\<adapter\>/: status, bus monitor, settings (eBUS, WiFi, password), firmware update |
| Telegrams | `cargo run -p openebus-cli -- <adapter> monitor` |
| Log (debug) | `nc <adapter> 3333` |
| Status | `curl http://<adapter>/status` (JSON: `/api/status`) |
| Update (CLI) | `tools/ota-update.sh <adapter>` (with `OPENEBUS_PASSWORD` once a password is set) |

### Password

Without a password, anyone on the network can change settings and install
firmware; the web interface says so. Set one in the web interface (Settings) or
on the serial console. Then these need it:

- web interface: settings, WiFi, password, firmware update, restart;
- HTTP API: `POST /api/*` and `POST /update`, as HTTP Basic authentication
  (any user name), e.g. `curl -u :<password>`;
- WebSocket API: `send` and `set_config` need a `login` message first (or
  Basic authentication on the upgrade request); the `hello` message says
  `"login_required": true`. `openebus` (CLI) reads `OPENEBUS_PASSWORD`.

Reading status and watching telegrams stays open. Only a salted, iterated
SHA-256 hash is stored; a wrong password costs one second. The password travels
in clear over plain HTTP: use it in your own network only. Forgot it? Use
`password clear` on the serial console.

Updates are written to the inactive app slot, CRC-verified, and only then
activated. A new firmware confirms itself after running 60 s with WiFi up.

Log level: `ESP_LOG` in `firmware/.cargo/esp-config.toml` (e.g. `debug` to
also see arbitration-only frames).

### 4. Sending

```sh
openebus <adapter> config                 # show settings (sending is disabled initially)
openebus <adapter> config --tx on         # enable sending (saved on the adapter)
openebus <adapter> send 08 07 04          # identification of the device at 08
```

At boot, the firmware reads the board's TX line (input, no pull) and expects
the transmitter-off level that the board file's TX polarity implies; if it
reads otherwise, the pin is never connected and the log says so.

Switching sending on connects the TX pin to the bus (once the bus signal is
stable: 5 `SYN`s within a second, so a bouncing plug or noise does not
count) and checks that the bus keeps working: a `SYN` must arrive within
0.5 s. Only then is "sending on" saved; until then a restart switches it off
again. Without a `SYN` (the pin holds the bus down, e.g. wrong TX polarity
in the board file), the adapter switches sending off, saves that, and
restarts to release the pin; the log says why.

(`openebus` is `cargo run -p openebus-cli --`.) The default master address is
`ff`: the lowest priority, so the adapter yields to all other masters. The
adapter does not answer requests addressed to it (slave address).

## WebSocket API

One JSON object per text frame; bus bytes are lowercase hex strings. The types
are defined in `openebus-api/src/lib.rs`.

```text
← {"type":"hello","protocol":1,"firmware":"0.1.0","board":"…","config":{…}}
← {"type":"telegram","ts":81234,"src":"10","dst":"08","pb":"b5","sb":"09","data":"0d","response":"3412"}
→ {"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":""}
← {"type":"result","id":7,"ok":true,"response":"0a…"}
← {"type":"result","id":8,"ok":false,"error":"no_response"}
→ {"type":"login","password":"…"}
← {"type":"config",…}                      (or an error "unauthorized")
→ {"type":"set_config","tx_enabled":true}
← {"type":"config","address":"ff","tx_enabled":true,"lockout":3,"retries":3}
← {"type":"status","signal":true}
```

Requests are processed one at a time (queue of 8). Telegrams sent by the
adapter itself also appear as `telegram` messages.

## Things to be aware of

- **Sending is unverified on hardware.** The arbitration timing (address start
  4300 … 4360 µs after the `SYN` start edge, §6.3/§10.8) depends on interrupt
  latency and the transceiver; the status page shows the measured range. Tune
  `ARBITRATION_ADVANCE_US` in the board file if it is outside the window.

- **Password over plain HTTP**: the password protects against changes by
  others in your network, but it travels unencrypted. Without a password,
  anyone in your network can send on the bus (once enabled), change settings
  and upload a firmware. The log (port 3333) and the setup access point (while
  it is open) are not protected.
- **Rollback is unverified**: the new firmware is booted as "pending" and
  confirms itself, but whether a broken update is rolled back automatically
  depends on the bootloader being built with rollback support, which is not
  verified for espflash's bundled bootloader. Without it, a firmware that
  crashes on boot needs USB to recover. Test updates on the bench first.
- **Patched dependency**: esp-hal-wifimanager 0.6.7 unconditionally declares
  a nightly-only `#![feature(...)]` that it does not use on stable. The copy in
  `firmware/patches/` removes that one line (see `[patch.crates-io]` in
  `firmware/Cargo.toml`). Drop the patch once upstream fixes it.
- **Patched dependency**: esp-storage 0.10.0 detects the flash size from the
  chip ID each time a `FlashStorage` is created. On the ESP32-C3 that
  detection returns 0 once flash has been read, after which every flash
  access fails (seen as unavailable settings storage and failing updates). The
  copy in `firmware/patches/esp-storage/` keeps the size detected first.

## Hardware abstraction

- **Chip**: esp-hal supports all ESP32 variants; the chip is selected through
  cargo features (`esp32c3` in `firmware/Cargo.toml`), and drivers like
  UART/GPIO are the same API on every chip.
- **Board**: `firmware/src/board/` maps the adapter's wiring (eBUS RX/TX pins,
  UART, LEDs, signal polarity) to the generic `Board` struct. The application
  only uses `Board`, so it does not change for new hardware.

### Adding a board

1. Copy `firmware/src/board/ebus_v5.rs` to `firmware/src/board/<your_board>.rs` and adjust
   the pins in `take_board!`, plus the `NAME`/polarity constants.
2. Register it in `firmware/src/board/mod.rs` (`#[cfg(feature = ...)] mod ...; pub use ...::*;`
   and in the `compile_error!` guard).
3. In `firmware/Cargo.toml`, add `board-<your-board> = ["<chip>"]`, and add a chip feature
   like the existing `esp32c3` one if your chip is new.
4. Check `firmware/partitions.csv` against your flash size.
5. Build with `cargo build --release --no-default-features --features board-<your-board> --target <target>`:

   | Chip | Target | Toolchain |
   |---|---|---|
   | ESP32-C2, C3 | `riscv32imc-unknown-none-elf` | stable |
   | ESP32-C5, C6, C61, H2 | `riscv32imac-unknown-none-elf` | stable |
   | ESP32-P4 | `riscv32imafc-unknown-none-elf` | stable |
   | ESP32, S2, S3 | `xtensa-*-none-elf` | `esp` (install with `espup`) |

## Open points

- [x] eBUS RX/TX polarity on the v5 board: both inverted (receiving, TX check and sending work).
- [ ] Verify LED polarity on the v5 board (`TODO(verify)` in `board/ebus_v5.rs`).
- [ ] Verify OTA rollback with the bundled bootloader.
- [x] Sending on the v5 board: arbitration delay 4321 µs (target 4300 … 4360) with
  `ARBITRATION_ADVANCE_US = 0`.
- [ ] Slave answering (requests to the adapter's slave address) and ACK for master-master telegrams to it.
- [ ] Python bindings for the host library.
- [ ] Idea: firmware integration tests in Espressif's emulator ([esp-emulator](https://github.com/espressif/esp-emulator)).
  A Rust harness would play the bus on UART1 (`--uart1-tcp`) and check what the firmware decodes.
  Open questions: whether the RX edge interrupt fires (arbitration may need pin stimulus via `--cosim-tcp`),
  and whether the WebSocket API is reachable over the emulated WiFi AP. Timing can't be checked this way,
  since the emulator isn't cycle-accurate.
- [ ] Idea: decoding, MQTT and polling on the adapter itself, so it needs no
  host. Checked, not started:
  - **Decoding:** port `ebus-decode` to `no_std` + alloc (file loading stays
    an optional feature for hosts) and generate fixed tables from the
    definition library at build time (`build.rs`). Names, units, labels and
    texts then live in flash; the whole library (590 KB of TOML, 41 device
    files) is estimated at 150–250 KB of tables. Which device type is at
    which address becomes a setting (NVS, web interface).
  - **Latest values:** no strings in RAM. Per value an index into the tables
    (2 bytes), the value (4), the time (4) and flags (changed, discovery
    sent): about 12 bytes, ~5 KB for 400 values; unknown registers store the
    register number instead of a name. A fixed array with one slot per table
    field of the configured devices needs no allocation at all.
  - **MQTT:** an embedded MQTT client (async, `no_std`) as one more task and
    socket: retained per-value topics and Home Assistant discovery, sent one
    message at a time as values first appear. A few KB of buffers.
  - **Polling:** read list as a setting; requests go straight into the bus
    driver's queue, paced as on the host.
  - **Shared code:** the poll and MQTT logic in `no_std` crates used by both
    the firmware and host programs, so they share tests.
  - **Budget:** firmware about 1.2 of 1.98 MB per app slot; about 75–80 KB of
    the ~90 KB free heap left (to be checked under load). Left out: history
    and databases (feed them from MQTT on a host if needed).

## License

All of openebus (software, firmware, hardware designs and device
definitions) is licensed under the GNU General Public License version 3
(GPL-3.0-only), see `LICENSE`.

The Wolf device definitions in `definitions/wolf/` are derived from the
parameter data published by the ism7mqtt project
(https://github.com/zivillian/ism7mqtt, GPL-3.0), an unofficial client for
Wolf's ISM7 gateway; see `definitions/README.md`.
