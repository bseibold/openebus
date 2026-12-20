# Development

Building, testing and changing openebus. For how the parts fit together, read
[architecture.md](architecture.md) first.

## Prerequisites

| For | Needs |
|---|---|
| host crates, tests | Rust 1.95 or newer (`rustup`) |
| firmware | `rustup target add riscv32imc-unknown-none-elf`, `cargo install espflash --locked` |
| web interfaces | Node.js 20 or newer with npm |
| hardware designs | KiCad 9, Python 3 |

## Repository layout

```text
openebus/
├── Cargo.toml            workspace with all host-side crates
├── ebus-protocol/        eBUS layer 2 (no_std, no alloc, no dependencies)
├── openebus-api/         WebSocket message types (no_std + alloc)
├── openebus-device/      firmware logic, tested on the host (no_std + alloc)
├── firmware/             ESP32 application (own workspace, ESP target)
│   ├── src/board/        one file per adapter board
│   └── patches/          patched copies of three dependencies
├── firmware-ui/          the adapter's web interface (Svelte)
├── openebus/             host library (tokio)
├── openebus-cli/         command line tool `openebus`
├── ebus-decode/          decoding with TOML definitions
├── openebus-library/     built-in definitions (standard eBUS, categories)
├── testdata/             frozen copy of a few device definitions (tests)
├── openebus-daemon/      daemon: API, web UI (frontend/), plugins
├── hardware/             KiCad schematic sketches
├── tools/ota-update.sh   build, sign and upload firmware over WiFi
├── tools/check-espsecure-compat.sh  cross-check signatures with espsecure
└── docs/                 this documentation
```

## Host crates

```sh
cargo build                       # everything in the workspace
cargo test                        # all host tests, firmware logic included
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

`openebus-device` and `ebus-protocol` are `no_std` but build and test on the
host like any crate. Most firmware behaviour (bus driver, master, arbitration
decisions, HTTP routing, OTA upload, password, console) is tested here,
without hardware.

### Signature compatibility with espsecure

Firmware signatures are in the format of ESP32 Secure Boot V2, so our tool and
esptool's `espsecure` must stay interchangeable. The test
`openebus-image/tests/espsecure_compat.rs` checks this without Python against
a fixture signed by espsecure (`openebus-image/tests/fixtures/`: a synthetic
image, the same signed with `firmware/keys/test.pem`, and the key id).
`tools/check-espsecure-compat.sh` repeats the cross-checks with a real
`espsecure` (image signed by us, verified by it and the reverse; co-signing in
both directions; `openebus image key-id` against `espsecure
digest_sbv2_public_key`; a key from `espsecure generate_signing_key`):

```sh
tools/check-espsecure-compat.sh                 # espsecure from PATH
ESPSECURE=~/.venv/bin/espsecure tools/check-espsecure-compat.sh
```

It handles both esptool 4.x (`sign_data`, `--append_signatures`) and 5.x
(`sign-data`, `--append-signatures`) command names. If the fixture ever has to
be regenerated: `espsecure sign_data --version 2 --keyfile firmware/keys/test.pem
--output openebus-image/tests/fixtures/synthetic.espsecure-signed.bin
openebus-image/tests/fixtures/synthetic.bin`.

### Host simulator

`openebus-sim` runs the firmware's HTTP server and state on a TCP port of the
host, for tests and for developing the web interface without an adapter:

```sh
cargo run -p openebus-sim -- --ui firmware-ui/dist   # http://127.0.0.1:8080
```

`--listen <addr>` changes the address, `--manual-button` stops the simulated
owner from pressing the button by itself, `--update-server <url>` sets the
default update server (`http://host[:port][/path]`; https gives the error
"TLS is not simulated"), `--firmware-key <pem>` and `--definitions-key
<pem>` (repeatable) name the public keys trusted for firmware images and for
downloaded device definitions (the simulator has no compiled-in keys; the
fixtures of `openebus-image/tests/fixtures/keys` do for a try-out, together
with a server directory made by `openebus image publish --server-dir`, board
`sim`, chip id 5). Real, with the device crate's own
logic on an in-memory "flash": login, password and sessions, settings, owner
keys (adding one needs the button: confirmed by the simulated owner, or in
tests by `Handle::press_button`), the status (board `sim`), the device
definitions (list, upload of an `.oedf` file, remove, in a `defs` partition
in RAM that a reboot keeps and rebuilds the library from, with the erase of
removed records at the boot), the device bindings (`/api/devices`) and the
decoded values (`/api/values`), fed by a simulated bus: the telegrams of the
firmware's `test-replay` hook (`openebus_device::replay`, a Wolf CHA at
address 08), one every 2 s (`--replay-ms <ms>`, `--no-replay`; `Options::
replay_interval` in tests). The same telegrams are the events of the
WebSocket API (`/ws`, the session of `openebus_device::ws`, at most 5
clients, then 503, as on the adapter): `hello` and `status` on connect,
`telegram` for every replay telegram, `config` after a `set_config`, login
(challenge and proof, or HTTP Basic on the upgrade) and the rights as with the
real adapter. A `send` goes to a simulated driver (one request after the
other, 20 ms each, a queue of 8): with sending off in the settings it is
answered `tx_disabled` (as on the adapter, sending is off at first: send
`set_config` `{"tx_enabled": true}` first), to the adapter's own address
`own_address`; a broadcast or a message to a master succeeds without a
response; a request for the same destination, command and data as a replay
telegram (e.g. `08 50 22 cc0c00`, response `5300`) gets that response; any
other message to a slave gets `no_ack`, as when nobody answers. A request that
reached the bus is also a `telegram` event (source: the adapter's address)
before its `result`, and counted in the status (`sent_ok`, `sent_failed`,
`send_failures.no_ack`, `decoded`, `signal`, `api_missed`). The log (`GET
/api/log`) is everything the process logs through the `log` crate, as lines
`secs.ms LEVEL message` in a 64 KB ring buffer of the process, which the
simulator binary also writes to stderr (with `RUST_LOG`; a program that
starts a simulator without a logger of its own gets level `info`
captured). A reboot (`POST /api/reboot`) drops all
connections and sessions and loads the state from the same storage again.

Updates are real (`openebus_device::updates::Updater`, over `Options::
update_server` and plain-http connections on tokio sockets): the settings,
the check, the install, the catalog (`/api/library`) and the downloads of the
definitions of bound devices (`Options::definitions_keys` are the trusted
keys). The simulator is board `sim` (chip id 5, channel `dev`, a first image
that is only a header with made-up metadata, `openebus_sim::image`) and
trusts the keys of `Options::firmware_keys` besides owner keys, with the
rules of the device (signature required, image equal to its manifest, the
selected channel, newer build). An install writes the image into a RAM
"slot" (`MemSlot`) and restarts: the next boot runs it, and the status shows
its version, commit, build, build time, size and signature (checked at that
boot). There is no trial after an install: the new image counts as
confirmed at once and nothing rolls back (`firmware.trial` stays `null`).
MQTT is real too (`openebus_device::mqtt::Client`): the settings and the CA
certificate (`/api/mqtt`, stored and kept over reboots), the state and error
text, and the publishing of the discovery messages and values to a broker over
plain TCP with the last will, the re-publish after a reconnect and the
backoff, as on the adapter (client id `openebus-000001`). TLS is not
simulated: with `tls` set the state is `error`, "TLS is not simulated".
Stubs, to be replaced step by step: WiFi and the firmware upload (each is marked `// sim: not simulated yet` in
`openebus-sim/src/sim.rs`). The simulator has no `Platform` of its own: its
`Sim` implements `device::Board` (the replay, the send responder, the RAM slot
and the reboot, the button that presses by itself), and `Sim::device()` builds
the generic `device::Device` from the state of the boot, as the firmware
builds it from its statics (`http::device`). Its tests (`openebus-sim/tests/`) speak real
HTTP to it (and, in `websocket.rs`, a real WebSocket client); `definitions.rs` builds the image of
`testdata/definitions/wolf/cha.toml` as `openebus definitions build` does,
`updates.rs` runs a small update server of its own and builds signed images
with `openebus_image::synthetic`, `mqtt.rs` a small MQTT broker that records
the packets of the client. The status has a `boot_id` (random at every boot).
The browser tests of the web interface are in `firmware-ui/e2e/` (see there).

## Testing device behaviour

The tests form a pyramid; each level checks what the one below cannot:

| Level | Where | What it checks | Speed |
|-------|-------|----------------|-------|
| Unit tests | `#[cfg(test)]` modules of each crate | one module's logic (parsing, the update policy, the session table) | ms |
| Black-box tests of the device | `openebus-device/tests/*.rs` | the behaviour of the whole device logic as the HTTP server uses it (`server::Platform`), on the in-memory HAL, with the test kit | ms, no sockets or threads |
| Simulator HTTP tests | `openebus-sim/tests/*.rs` | the same logic behind real HTTP, WebSocket and TCP (routing, headers, cookies, timing in real time) | seconds |
| Browser tests | `firmware-ui/e2e/` (Playwright) | the web interface against the simulator | tens of seconds |
| The devkit | an ESP32-C6 or C3 board ([Firmware](#firmware)) | what only hardware has: flash, WiFi, interrupts, the button, TLS | manual |

The black-box tests are where a behaviour is specified once, in terms of what
the user sees (an answer, a stored setting, a packet to the broker, a
restart), not of the structs behind it. A test that fails there points at the
device logic; one that fails only in the simulator points at the transport.

### The test kit

`openebus_device::testkit` (feature `mem`; the integration tests enable it
through a dev-dependency of the crate on itself) builds a `TestDevice`: the
generic `device::Device` of the firmware and the simulator, on `hal::mem::Mem`
as "flash" and a made-up `Board` (a button, a RAM update slot, a running image
of version 1.0.0 on the `dev` channel, the WiFi network `kit-net`). Its
documentation (`cargo doc -p openebus-device --features mem --open`) has the
rules for time, background tasks, restarts and reboots; in short:

- `td.platform()` is the `Platform` the HTTP server calls; sync methods are
  called directly, async ones through `td.call(|p| p.set_config(&update))`.
  Import only `server::Platform` (the device also implements `ws::Host` and
  `updates::Host` with methods of the same names). A future must not borrow a
  temporary created inside the closure: build the argument first.
- The clock is fake. A `sleep` (a wrong password waits a second) costs no real
  time; `td.advance_ms(n)` moves the clock, `td.run_for(ms)` moves it while the
  background tasks (the updater's schedule, the MQTT client) run.
- `td.telegram("30 08 50 22 cc0c00 / 5300")` puts a telegram on the bus (the
  format of `replay.rs`): decoded into the values, sent to WebSocket clients
  (`td.websocket(..)`).
- `td.net()` is the network: `serve` paths for an update server
  (`td.offer_firmware(..)`, `offer_catalog`, `offer_definition`) or `broker(0)`
  to be a MQTT broker, then read `written(i)` (`testkit::mqtt_packets` decodes
  it). `td.slot()` is the update slot, `td.mem()` the storage.
- `Platform::restart` never returns: the board counts it
  (`td.restarts()`) and unwinds, the kit catches it. `td.expect_restart(..)`
  runs a call that must restart; a restart in a background task (an installed
  update) ends `run_for`. The boot is then over; the test calls `td.reboot()`
  when it wants the next one: sessions, the updater and the MQTT client are
  new, the settings, keys, definitions, WiFi and the slot are kept.
- `td.press_button()`, `td.press_button_in(ms)` (while a request waits for
  the button), `set_button_present`, `set_trial`, `set_migrating`,
  `set_rolled_back` set up the board. `td.request(&Request::post(..))` sends a
  request through `server::handle`, for what the routes decide (a confirmation
  that waits for the button, a refusal during a trial, the answer before a
  restart); prefer `Platform` calls everywhere else.
- Test data: `testkit::{signed_firmware, signed_definition, definition,
  device, manifest, login_proof}` and the signers `Signer::{Trusted, Other}`
  (fixture keys of `openebus-image`; RSA signing is slow in debug builds, so
  the results are cached).

### Writing a black-box test

Put it in the file of its area in `openebus-device/tests/` (or a new file;
no setup is needed), named for the behaviour, with a comment on why when it
is not obvious:

```rust
#[test]
fn a_wrong_basic_password_is_refused_after_a_second_against_guessing() {
    let td = TestDevice::new();
    let by = td.call(|p| p.caller(None, None));
    td.call(|p| p.set_password(PasswordOp::Plain("correct horse".into()), &by)).unwrap();
    let before = td.now_ms();
    let header = basic_header("wrong horse");
    assert!(!td.call(|p| p.caller(Some(&header), None)).authorized());
    assert_eq!(td.now_ms() - before, 1000);
}
```

Assert on answers and observations (`with_status`, `td.mem()`, `td.net()`,
`td.restarts()`), not on fields of the state structs, so a refactoring that
keeps the behaviour keeps the tests. If a test needs something the kit cannot
do yet, add it to the kit (with a line in its documentation), not to the
device crate. A real bug found this way gets an `#[ignore = "bug: .."]` test
until it is fixed. Run them with `cargo test -p openebus-device --tests`
(about 3 s).

## Firmware

```sh
cd firmware
cargo build --release             # build
cargo run --release               # build, flash over USB, show the log
../tools/ota-update.sh <adapter>  # build and upload over WiFi
# SIGNING_KEY=<a>.pem[,<b>.pem] ... # sign with other private key(s) (default firmware/keys/test.pem)
# NO_SIGNATURE_CHECK=1 [SIGNING_KEY=none] ../tools/ota-update.sh <adapter>
#                                 # ask the adapter to skip the signature check
```

Own signing key (firmware that trusts only your key, and moving an adapter
to it): see [firmware/keys/README.md](../firmware/keys/README.md#using-your-own-key).

Log without USB: `nc <adapter> 3333` (buffer, then live) or
`curl http://<adapter>/api/log` (buffer only). The buffer (`netlog.rs`, ring
logic in `openebus-device/src/ringlog.rs`) is 6 KB of RTC fast RAM, which
survives software, OTA, panic and watchdog resets (not power-on); log lines
of the previous boot are shown before the `--- boot N ... ---` line. The OTA script
stops reading at the `DONE:`/`ERROR:` line.

- `firmware/` is not part of the root workspace: it builds for
  `riscv32imc-unknown-none-elf` with its own `.cargo/config.toml`.
- `cargo run` is `tools/flash.sh`: it builds a merged image with
  `espflash save-image --merge` (only for bootloader and partition table), saves
  and signs the app image (`SIGNING_KEY`, default the test key
  `firmware/keys/test.pem`), flashes bootloader, partition table and app into
  `ota_0`, and erases `otadata` so the adapter boots `ota_0` even after OTA
  updates. NVS (WiFi network, settings, password) is kept. `NO_MONITOR=1`
  skips the log, `DRY_RUN=1` prints the flash commands instead of running
  them. See [Signed firmware images](firmware-signing.md).
  CI, reproducible release builds (`tools/repro-build.sh`) and signing
  releases: [releases.md](releases.md).
- Plain passwords (HTTP Basic, the console) are checked with PBKDF2 on the
  SHA accelerator (`firmware/src/hwsha.rs`, by its registers; self-tested
  against the software at boot, which it falls back to). The feature
  `bench-pbkdf2` logs software, esp-hal `ShaDigest` and register timings at
  boot. ESP32-C3: 67, 28 and 17 µs per iteration.
- Log level: `ESP_LOG` in `firmware/.cargo/esp-config.toml` (`debug` also
  shows arbitration-only frames). Release builds contain only `info` and
  above (`log` feature `release_max_level_info`, 30 KB less flash): for
  `debug` or `trace`, build with `--profile release-debug-log` (release
  with debug assertions; `PROFILE=release-debug-log tools/ota-update.sh`).
  A debug build does not fit the C3's slot.
- The crypto crates (TLS, signature checks) are optimised for size
  (`opt-level = "z"` in `firmware/Cargo.toml`, 42 KB less flash on the C3);
  everything else, the bus code included, keeps `"s"`.
- `firmware/build.rs` embeds the version (`OPENEBUS_VERSION` from `git
  describe --tags --match 'v[0-9]*'`: `0.2.0` on the tagged commit,
  `0.2.0-5-g34cad8f3` after it, `<Cargo version>-g<commit>` before the first
  tag, `-dirty` for uncommitted changes; `OPENEBUS_COMMIT`, with `-dirty`
  likewise, and `OPENEBUS_BUILD`: the commit time, or the
  build time for uncommitted changes, labelled "committed" or "built"
  wherever it is shown), the signed
  image block (`OPENEBUS_CHANNEL`, default `dev`), the update defaults
  (`OPENEBUS_UPDATE_SERVER`, `OPENEBUS_UPDATE_FIRST_CHECK_SECS`,
  `OPENEBUS_UPDATE_HOUR_SECS`), the trusted public keys
  (`OPENEBUS_TRUSTED_KEYS`, default all of `firmware/keys/*.pub.pem`) and the web
  interface.

### RTC memory

What survives a reset lives in 7 KB of RTC fast RAM (`firmware/src/rtcmem.rs`,
layout in `openebus-device/src/rtcmem.rs`): a header (magic `OERT`, entry
count, CRC-32 over the header and the entry headers) followed by
tag-length-value entries, 4-byte aligned:

| Tag | Content | Size |
|---|---|---|
| 1 `TAG_LOG` | log ring buffer (`ringlog`) | 6144 |
| 2 `TAG_ROLLBACK` | state before the last update (`rollback::Record`) | 20 |

At boot (`rtcmem::init`, first thing after the heap) the firmware lays out
its entries and moves over the content of every entry the previous firmware
had with the same tag and length, wherever it was. So a new firmware keeps
the log and the rollback record even when entries were added, dropped,
reordered or resized; an entry whose length changed starts zeroed. Each entry
still validates its own content. Never reuse a tag for different content:
give changed content a new tag (or a new length). The memory is zeroed by a
power-on reset only.

### Testing automatic updates with a local server

```sh
# a signed newer build into a server directory: its time is the commit time,
# so commit again (or build with uncommitted changes: the current time)
openebus image publish --server-dir /tmp/updsrv signed.bin     # -> /tmp/updsrv/<board>/<channel>/
python3 -m http.server 8099 --directory /tmp/updsrv           # reachable from the adapter
curl -u :pw -X POST http://<adapter>/api/updates -d '{"server":"http://<host-ip>:8099"}'
curl -u :pw -X POST http://<adapter>/api/updates/check        # "available"
curl -u :pw -X POST http://<adapter>/api/updates/install      # downloads, restarts
```

For `https://` use a self-signed certificate (it is not checked) and a TLS 1.3
server, e.g. Python's `ssl` module:

```sh
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -keyout key.pem -out cert.pem -days 30 -subj /CN=localhost
python3 - <<'PY'
import http.server, ssl, functools
srv = http.server.ThreadingHTTPServer(("0.0.0.0", 8443),
    functools.partial(http.server.SimpleHTTPRequestHandler, directory="/tmp/updsrv"))
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain("cert.pem", "key.pem")
ctx.minimum_version = ssl.TLSVersion.TLSv1_3   # TLSv1_2 as maximum: must be refused
srv.socket = ctx.wrap_socket(srv.socket, server_side=True)
srv.serve_forever()
PY
curl -u :pw -X POST http://<adapter>/api/updates -d '{"server":"https://<host-ip>:8443"}'
```

A `do_GET` that answers `302` with a `Location` to another port or scheme
tests the redirects.

The channel defaults to the build's `OPENEBUS_CHANNEL` (`dev`), so publish a
`dev` build or set `{"channel": ...}`. To see the automatic path within
minutes build the running firmware with
`OPENEBUS_UPDATE_FIRST_CHECK_SECS=90 OPENEBUS_UPDATE_HOUR_SECS=60` (the first
check after 90 s, `interval_h: 1` means 60 s), switch `auto` on and publish a
build of a later commit (or with uncommitted changes, which uses the time of
the build). `OPENEBUS_UPDATE_SERVER` sets the
default server of a build. An older build, or a manifest that claims more than
the image holds, is refused (`last_error` says why). See [updates.md](updates.md).

### Web interface of the adapter

`firmware/build.rs` builds `firmware-ui/` when needed: `npm ci` when
`node_modules` is missing, `npm run build` when a source file is newer than
`dist/`. The result is embedded gzipped. Without npm, or with
`OPENEBUS_SKIP_UI` set, the existing build is embedded; without any, the
firmware serves a short note instead.

For UI development:

```sh
cd firmware-ui
npm ci
npm run dev       # Vite dev server
npm run format    # Prettier (CI: npm run format:check)
npm run check     # type check
npm test          # unit tests
npm run e2e       # browser tests against the host simulator, see below
```

#### Browser tests

`firmware-ui/e2e/` has Playwright tests (Chromium) of the web interface against
the [host simulator](#host-simulator): the real interface in a real browser on
the device logic of the firmware. Every test starts a simulator of its own on a
free port (`e2e/fixtures.ts`), so it begins with the adapter's factory state
and no test depends on another. The simulator answers only what the adapter
answers; a test that restarts the adapter does it with `POST /api/reboot`.
Nothing is built by the tests, build first:

```sh
cargo build -p openebus-sim -p openebus-cli   # target/debug/ (OPENEBUS_BIN_DIR: elsewhere)
cd firmware-ui
npm ci && npm run build                       # dist/, what the simulator serves
npx playwright install chromium               # once (CI: --with-deps)
npm run e2e                                   # about a minute
npx playwright test restart                   # one file
```

The global setup (`e2e/global-setup.ts`) makes the files the tests use with the
workspace's tools: the definition file of `wolf/cha` (`openebus definitions
build`) and a firmware update for the simulator, signed with a throwaway key
(`sim-image`, a binary of `openebus-sim` that writes a synthetic image,
`openebus image sign` and `publish`); the test of the new firmware serves it
with a static server and starts the simulator with `--update-server` and
`--firmware-key`. The simulator's restarts and the page's status poll (every
5 s) set the pace of the restart tests.

`PLAYWRIGHT_CHROMIUM_EXECUTABLE=/path/to/chrome` runs another Chromium than
the one Playwright installed (e.g. when the cached browser is of another
version than `@playwright/test`; a `chrome-headless-shell` of the cache works).
After a failure `npx playwright show-report` (CI: artifact `playwright-report`)
and `npx playwright show-trace test-results/<test>/trace.zip` show what the
browser saw.

### Boards

| Feature | Board | Chip | Status |
|---|---|---|---|
| `board-ebus-v5` (default) | eBUS Adapter Shield v5 | ESP32-C3 | tested: receiving, sending, arbitration, the button (GPIO9, shared with the blue LED, read with the chip's pull-up) |
| `board-ebus-c6` | eBUS Adapter C6 Shield and C6 Stick | ESP32-C6 | **untested**: builds, never run on the hardware |
| `board-ebus-c5` | eBUS Adapter C5 Shield | ESP32-C5 | **untested**: builds, never run on the hardware |
| `board-devkit-c3` | ESP32-C3 development boards (Seeed XIAO ESP32-C3 ...) | ESP32-C3 | for development without an adapter: v5 eBUS pins, no LEDs, BOOT button (GPIO9) read directly; tested on a XIAO (button login, Improv). With `test-replay` it shows values without a bus |
| `board-devkit-c6` | ESP32-C6 development boards (ESP32-C6-DevKitC-1 ...) | ESP32-C6 | for development without an adapter: v5 eBUS pins (GPIO7 RX, GPIO10 TX), no LEDs, BOOT button (GPIO9) read directly; tested on a DevKitC-1 (boot, console, WiFi). With `test-replay` it shows values without a bus |
| `board-basic-rpi0-r0` | openebus basic, Raspberry Pi Zero HAT, revision r0 ([hardware](../hardware/README.md)) | ESP32-C3 | **untested**: written from the schematic, no board built yet; for use on USB (the Pi's UART is not supported yet). eBUS GPIO6 RX, GPIO8 TX, both plain UART polarity; one red LED (GPIO10, active high) for errors; BOOT button GPIO9. Not built by CI |
| `board-plus-rpi0-r0` | openebus plus, Raspberry Pi Zero HAT, revision r0 | ESP32-C6 | **untested**, as basic-rpi0-r0. eBUS GPIO2 RX, GPIO3 TX (TX inverted; the standalone plus has GPIO4/GPIO5); LEDs bus GPIO6, network GPIO7, error GPIO14 (active high); BOOT button GPIO9. Not built by CI |

The board ids of the openebus adapters end in the board revision (`-r0`:
not released yet); a new revision gets its own board file, so updates never
mix up revisions.

The C6 and C5 board files were written without the hardware. The pins come
from adapter.ebusd.eu. Assumed, not measured: the polarity (RX and TX
inverted, as on the v5), the arbitration advance (the v5 value, 0) and the
LED levels (as on the v5: active low, open-drain; if wrong the LEDs stay
dark). The RGB LED of these boards (one data pin, addressable) is not
driven, so there is no network LED; the C6's eBUS LED has no documented pin
and is not used either. Their buttons (C6: GPIO9, C5: GPIO28, own pins)
are read as wired to ground, untested. Each module's documentation (`src/board/ebus_c6.rs`,
`ebus_c5.rs`) says where each value comes from. Status and API show the
board name with "untested board file".

On a first run, follow "Getting the polarities right" below before
enabling sending. Sending is off by default and the TX pin is not connected
to the UART until it is enabled, so a wrong setting cannot disturb the bus
while only receiving.

Building and flashing (the C6 and C5 need the `riscv32imac` target; the
tools take the chip from `CHIP`):

```sh
cd firmware
cargo build --release --no-default-features --features board-ebus-c6,tls \
  --target riscv32imac-unknown-none-elf
# USB (builds with CARGO_ARGS when given no ELF):
CHIP=esp32c6 CARGO_ARGS="--no-default-features --features board-ebus-c6,tls \
  --target riscv32imac-unknown-none-elf" ../tools/flash.sh
# OTA, to an adapter already running openebus on that board:
CHIP=esp32c6 CARGO_ARGS="--no-default-features --features board-ebus-c6,tls \
  --target riscv32imac-unknown-none-elf" ../tools/ota-update.sh <adapter>
```

For the C5 use `board-ebus-c5` and `CHIP=esp32c5`. An update only installs
an image of the same board and chip (`openebus-device/src/ota.rs`).

### Adding a board

```mermaid
flowchart LR
    a["copy src/board/ebus_v5.rs<br/>to src/board/my_board.rs"] --> b["set pins in take_board!,<br/>NAME, polarities, LEDs"]
    b --> c["register in board/mod.rs"]
    c --> d["feature board-my-board<br/>in Cargo.toml"]
    d --> e["check partitions.csv<br/>against the flash size"]
    e --> f["build with<br/>--no-default-features<br/>--features board-my-board"]
```

1. Copy `firmware/src/board/ebus_v5.rs` to `firmware/src/board/<board>.rs`
   and adjust the pins in `take_board!` and the constants:

   | Constant | Meaning |
   |---|---|
   | `NAME` | shown in the status and API |
   | `EBUS_RX_INVERTED` | RX pin low means bus HIGH |
   | `EBUS_TX_INVERTED` | TX pin high pulls the bus LOW |
   | `ARBITRATION_ADVANCE_US` | send the arbitration address this much earlier to compensate transceiver and UART delays |
   | `LED_ON`, `LED_OPEN_DRAIN` | LED polarity and drive |

2. Register it in `firmware/src/board/mod.rs` (`#[cfg(feature = ...)] mod ...;
   pub use ...::*;` and in the `compile_error!` guard).
3. In `firmware/Cargo.toml`, add `board-<board> = ["<chip>"]`, and a chip
   feature like `esp32c3` if the chip is new.
4. Check `firmware/partitions.csv` against the flash size, and the size of
   the reclaimed heap in `src/bin/main.rs` against `dram2_seg` in esp-hal's
   `memory.x` for the chip (C3 66320 bytes, C6 and C5 65536).
5. Build with `cargo build --release --no-default-features --features
   board-<board> --target <target>`:

   | Chip | Target | Toolchain |
   |---|---|---|
   | ESP32-C2, C3 | `riscv32imc-unknown-none-elf` | stable |
   | ESP32-C5, C6, C61, H2 | `riscv32imac-unknown-none-elf` | stable |
   | ESP32-P4 | `riscv32imafc-unknown-none-elf` | stable |
   | ESP32, S2, S3 | `xtensa-*-none-elf` | `esp` (install with `espup`) |

Getting the polarities right on a new board:

- **RX:** with the wrong setting, no `SYN` is decoded and the bus signal
  stays absent. Flip `EBUS_RX_INVERTED`.
- **TX:** leave sending off, and look at "TX at rest" on the status page. It
  reads the TX line at boot (input, no pull) and compares it with the level
  the setting implies for "transmitter off". Only enable sending once it
  matches; the transmit check catches the remaining cases.
- **Arbitration timing:** after enabling sending, send a few requests and
  check the measured arbitration delay on the status page; adjust
  `ARBITRATION_ADVANCE_US` until it is within 4300–4360 µs.

### Patched dependencies

Three dependencies are used as patched copies in `firmware/patches/` (see
`[patch.crates-io]` in `firmware/Cargo.toml`). Drop them once upstream fixes
the issues.

- **esp-hal-wifimanager 0.6.7**
  ([upstream](https://github.com/filipton/esp-hal-wifimanager)) declares a
  nightly-only `#![feature(...)]` it does not use on stable; the copy removes
  that line. It also adds `Nvs::keys` (all keys of its namespace), for the
  factory reset (`firmware/src/factory.rs`).
- **esp-storage 0.10.0** ([upstream](https://github.com/esp-rs/esp-hal))
  detects the flash size from the chip ID each time a `FlashStorage` is
  created. On the ESP32-C3 that detection returns 0 once flash has been read,
  after which every flash access fails (unavailable settings, failing
  updates). The copy keeps the size detected first.
- **embedded-tls 0.19.0** ([upstream](https://github.com/drogue-iot/embedded-tls))
  refuses every certificate that carries a name when no host name is given
  (connecting by IP address), although `set_hostname_verification` documents
  that the name check is enabled by giving one. The copy skips the name check
  then (`src/pki.rs`, `tls_hostname_match`); used by MQTT with a CA
  certificate and an IP address as host ([standalone.md](standalone.md#tls)).

## openebus-daemon

```sh
cd openebus-daemon
make build        # frontend (npm ci && npm run build), then cargo build --release
make check        # fmt, clippy, tests, frontend checks
make install      # build, then restart the systemd user service
```

Frontend development: `cd frontend && npm ci && npm run dev` (proxies `/api`
to a daemon on port 8090). After API changes, `npm run gen:api` regenerates
the TypeScript types from the daemon's OpenAPI description. See
[openebus-daemon/README.md](../openebus-daemon/README.md).

## Hardware designs

`hardware/` holds two adapter variants as generated KiCad projects. Each
`gen.py` defines the circuit in Python; `hardware/check.sh <directory>`
regenerates the project, runs KiCad's rule check, compares netlists and
exports the PDF. Edits made in KiCad are lost on the next generation. These
are untested sketches; see [hardware/README.md](../hardware/README.md).

## Documentation

`docs/*.md`, the `README` and the READMEs of the daemon, the device library,
the keys and the hardware are also published as one book on the project's
site ([releases.md](releases.md)). To see it locally:

```sh
cargo install --locked mdbook --version 0.5.4
cargo install --locked mdbook-mermaid --version 0.17.1
python3 tools/pages/build_docs.py target/docs bseibold/openebus
python3 -m http.server -d target/docs     # http://localhost:8000/
```

Links between these files work on GitHub and in the book alike: write them
as relative links between the files. A new file in `docs/` needs an entry in
`CHAPTERS` of `tools/pages/build_docs.py`.

## Conventions

- **Language:** English for all names, comments, log messages and
  documentation; German appears only as translations in UI texts and
  definitions.
- **Spec references:** section numbers (§) in comments refer to the eBUS
  specification "Physikalische Schicht – OSI 1, Verbindungsschicht – OSI 2",
  V1.3.1.
- **Sans-IO:** protocol and device logic take time and input as arguments and
  return actions; hardware access stays in `firmware/`. New logic goes into
  `openebus-device` with tests where possible.
- **Safety first on the bus:** anything that can send must be off by default
  and fail towards not sending.
- **Commits:** small, with a message that says what changed and why.

## Watchdog

`firmware/src/watchdog.rs`: MWDT0 (esp-hal disables all watchdogs in `init`),
armed right after `esp_rtos::start` with a 30 s timeout, action reset of the
whole system, fed every 5 s by the `watchdog::run` task, which starts before
the WiFi setup (waiting there is `await`ing). Longest blocking operations
found: flash writes erase per 4 KB sector inside `FlashStorage::write` (a
chunk takes tens to a few hundred ms, `esp-hal-ota` does not erase the slot in
`begin`), RSA verify ~145 ms, TLS handshake ~150 ms; the boot self-check hashes
in chunks with `await`s. The feed is unconditional (no per-task heartbeat:
WiFi down, provisioning and a silent bus are normal states). A panic spins in
esp-backtrace's halt loop, so the watchdog resets after 30 s.

Test hook: build with `--features test-hang` (never in normal builds) and
`POST /api/test/hang` (password) blocks the executor. Measured on the bench:
the adapter answered again 28 s later, log `reset reason CoreMwdt0, log kept`.
Only trigger it after the boot was confirmed (uptime > 60 s):
`CARGO_ARGS="--features test-hang" tools/ota-update.sh <ip>`, then install a
normal build again.

### Testing the rollback

Test hooks (never in normal builds); install them over WiFi from a normal
build, the adapter must come back with the normal build by itself:

- `--features test-hang-boot`: hangs 20 s after boot, before the boot is
  confirmed; the watchdog resets the chip after 30 s, the next boot finds the
  unconfirmed trial and rolls back (about 1 minute).
- `--features test-no-health`: WiFi and eBUS count as absent during the trial
  (and as required), so the firmware is rolled back when the deadline is
  reached. Set a short deadline with the build environment, e.g.
  `OPENEBUS_TRIAL_DEADLINE_S=90 CARGO_ARGS="--features test-no-health"
  tools/ota-update.sh <ip>` (default 300 s; the 60 s confirmation time is
  fixed, so use more than 60).

Check `GET /api/status` (`firmware.trial`, `firmware.last_rollback`) and the
log (`nc <ip> 3333`, lines `rollback:`). The unit tests of the decisions
(power loss at every step, eBUS present or absent before the update) are in
`openebus-device/src/rollback.rs`.

## Open points

- [x] OTA rollback: the bundled bootloader does not roll back (a
  `test-hang-boot` build was reset by the watchdog for ever), so the firmware
  does it itself, see [updates.md](updates.md#rollback). Open: a crash before
  the early boot check (in `esp_hal::init` etc.) is not caught; that needs a
  rollback-capable ESP-IDF bootloader (custom build).
- [ ] Slave function: answering requests to the adapter's slave address, and
  ACK for master-master telegrams to it.
- [ ] Python bindings for the host library.
- [ ] Firmware integration tests in Espressif's emulator
  ([esp-emulator](https://github.com/espressif/esp-emulator)): a Rust harness
  would play the bus on UART1 (`--uart1-tcp`) and check what the firmware
  decodes. Open: whether the RX edge interrupt fires (arbitration may need pin
  stimulus via `--cosim-tcp`), and whether the WebSocket API is reachable over
  the emulated WiFi. Timing cannot be checked this way.

Done: RX/TX polarity, LED polarity and sending on the v5 board (arbitration
delay 4321 µs with `ARBITRATION_ADVANCE_US = 0`).

## Standalone adapter

Decoding, values, MQTT and polling on the adapter itself: see
[standalone.md](standalone.md).
