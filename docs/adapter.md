# The adapter

Everything about operating an adapter with the openebus firmware: web
interface, serial console, LEDs, password, sending and updates. First
installation: see [getting-started.md](getting-started.md).

## Interfaces at a glance

| Interface | Address | For |
|---|---|---|
| Web interface | `http://<adapter>/` | status, live bus monitor, settings, firmware update |
| WebSocket API | `ws://<adapter>/ws` | programs: telegrams, sending, settings ([websocket-api.md](websocket-api.md)) |
| HTTP API | `http://<adapter>/api/...` | status JSON, settings, updates ([websocket-api.md](websocket-api.md#http-api)) |
| Status text | `http://<adapter>/status` | `curl`-friendly status |
| Log | TCP port 3333 (`nc <adapter> 3333`), `http://<adapter>/api/log` | debugging; includes the lines before the last restart |
| Serial console | USB, any baud rate | WiFi and password without network, log |

`<adapter>` is the IP address or the host name `openebus-XXXXXX`.

## Web interface

| Page | Shows |
|---|---|
| **Status** | firmware version, build, channel, secure version, Secure Boot state of the chip (off, or on with its key names; a warning if the public test key is one of them) and signature (signer names; "test key only" is flagged; signed by an unknown key is "untrusted"), board, uptime, WiFi signal, memory and flash use; bus signal, counters (telegrams, unanswered, rejected, errors, sent), arbitration timing, transmit pin check |
| **Monitor** | live telegrams and bus errors (with their raw bytes), filter, pause |
| **Settings** | eBUS (sending on/off, master address, lockout, retries), WiFi network, password, restart |
| **Update** | firmware upload |

The interface is in English and German (language switch in the header). The
header badge shows whether the bus signal is present.

## LEDs (eBUS Adapter Shield v5)

| LED | Meaning |
|---|---|
| blue | flashes on bus activity (received or sent bytes) |
| green | flashes on network activity (HTTP, WebSocket) |
| red | blinks once per second while something is wrong: no WiFi connection, no bus signal, or a failed transmit check. Blue and green stay off meanwhile. |

On boards whose button the firmware reads (not the Shield v5 for now, see
below), the button's feedback takes precedence: green blinks fast while
something waits for the press (a button login, an upload or a new signing
key), red is on while releasing the button would reset the WiFi.

## Push button

| Press | Does |
|---|---|
| short (up to 3 s) | **confirms a button login**: in the web interface choose "Log in with the button", then press within 60 s (green blinks fast while it waits). That browser is logged in for 10 minutes and can set a new password without the old one. **Or confirms a firmware upload** that is not signed by a key the adapter trusts (your own build, "Skip the signature check"): the adapter waits 60 s for the press after the upload. **Or confirms a new signing key** (Settings → "Your signing keys"). A press without anything waiting does nothing. |
| hold 10 s, then release | **WiFi reset**: forgets the network and restarts into the setup access point (as `wifi forget`). Red lights up at 10 s: release then. |
| release between 3 and 10 s, or hold longer than 20 s | nothing (cancelled) |

The action happens on release. Only one thing can wait for the button at a
time (a button login, an upload or a new key): if the web interface says
another device is waiting, don't press (you would log in that device,
install its firmware or trust its key). The button login needs physical access, as the serial
console does (which can remove the password too); it is logged. During a
firmware trial the WiFi reset is refused (it would restart the adapter).

**On the Shield v5 the firmware does not use the button yet.** It shares
GPIO9 with the blue LED, and with bus traffic the pin read as pressed
although nobody touched it (which reset the WiFi). Until reading it is
verified on that board, use the serial console instead: it can remove the
password (`password clear`), add signing keys (`owner-key add`) and reset
the WiFi (`wifi forget`). Pressing the button still lights the blue LED
(also without firmware: a quick check of the power supply). GPIO9 is a strapping pin: **held while the adapter powers up, the
chip starts in USB download mode** instead of the firmware; release it and
reconnect power.

## Serial console

Connect USB and open the serial port with any terminal program (`picocom`,
`screen`, PuTTY; any baud rate). The console works from boot on, also while
the WiFi setup access point is open, and shows the log.

The same port speaks [Improv Wi-Fi](https://www.improv-wifi.com/serial/),
which the [web flasher](https://bseibold.github.io/openebus/) uses to set
up the WiFi: device info, the networks seen by the setup scan, and the
network to join. Without a saved network the adapter joins it at once and
reports its address, without a restart (the WiFi manager's setup mode,
`esp_hal_wifimanager::provision`); with a saved one it saves the new one and
restarts. Improv packets (`IMPROV` at the start of a line) are not console
input (`openebus_device::improv`).

| Command | Does |
|---|---|
| `status` | firmware (including signature check), WiFi, password, bus counters |
| `wifi <ssid> [password]` | save a network and restart |
| `wifi forget` | forget the network, restart into the setup access point |
| `password <new password>` | set the web interface password |
| `password clear` | remove the password |
| `factory-reset [keep-wifi]` | delete all settings and restart (see [Factory reset](#factory-reset)) |
| `owner-key` | list your signing keys |
| `owner-key add <key id> <name>` | trust your signing key (no button needed here; see [Owner keys](firmware-signing.md#owner-keys)) |
| `owner-key remove <slot>` | no longer trust it |
| `reboot` | restart |
| `help` | list the commands |

Values with spaces go in double quotes: `wifi "My Network" "my pass phrase"`.
Inside quotes, `\"` and `\\` stand for `"` and `\`.

A status line is logged every minute:

```text
status: up 2d 04:12:33, wifi 192.168.1.50 -61 dBm, heap 41210 B, eBUS 4210 bytes/min, 182311 telegrams, 20517 unanswered, 3 failed, 0 rx errors, sent 412 ok / 0 failed
```

## Log

The adapter keeps the last ~6 KB of log lines (timestamp in seconds since
boot) in RAM that survives restarts: `nc <adapter> 3333` first prints this
buffer, then follows live; `curl http://<adapter>/api/log` returns just the
buffer. So the lines before a restart (OTA update, reboot, panic, watchdog)
and the boot, WiFi and self-check messages are available afterwards. Each boot
starts with `--- boot N, reset reason X, log kept ---`; a power-on reset
clears the buffer. When the buffer is full, the oldest lines are dropped.
Debug-level bus telegrams fill it quickly.

## Watchdog

A hardware watchdog (main system watchdog of timer group 0) resets the whole
chip if the firmware stops running: a task that blocks or loops without
yielding, a deadlock, or a panic (the panic handler halts). A low-priority
task feeds it every 5 s; the timeout is 30 s, far above the longest
legitimate blocking operation (flash sector erase and write, RSA check,
TLS handshake: well below 1 s each; waiting for WiFi or the setup access
point does not block). After such a reset the log shows
`--- boot N, reset reason CoreMwdt0, log kept ---`. A hang therefore costs
about 30 s of downtime. A new firmware that hangs before it confirms itself
is rolled back to the previous firmware by the next boot (see
[Rollback](updates.md#rollback); the bundled bootloader does not do that). A
new firmware is confirmed only when WiFi and, if the adapter had an eBUS signal
before the update, the eBUS signal are back; the status page shows the trial
and a banner after a rollback.

## WiFi

- Without a saved network, or if it cannot be reached at boot, the adapter
  opens the setup access point `openebus-XXXXXX` with a captive portal. While
  it is open, the adapter restarts after 10 minutes to try the saved network
  again (e.g. after a router outage).
- Change the network in the web interface (Settings → WiFi) or on the console;
  the adapter restarts and joins the new network. If that fails, it opens the
  setup access point.
- The adapter keeps listening on the bus while WiFi is being set up.

## Password

Without a password, anyone in your network can change settings, send on the
bus (once sending is enabled) and install firmware; the web interface warns
about this. With a password set, these need it:

- in the web interface: settings, WiFi, password, firmware update, restart;
- in the HTTP API: every `POST`, with a session (after a login) or HTTP
  Basic authentication with any user name (`curl -u :<password> ...`, if
  plain passwords are allowed);
- in the WebSocket API: `send` and `set_config`, after a login on the
  connection. The CLI reads the password from `OPENEBUS_PASSWORD`.

Reading the status and watching telegrams stays open to everyone.

The password does not cross the network: the web interface, the CLI and
the daemon log in with a challenge (the adapter sends a one-time value, the
client answers with a proof computed from the password), and the web
interface then has a session cookie (30 minutes without use, at most 12
hours; "Log out" ends it). The adapter stores only a key derived from the
password (PBKDF2, 10 000 iterations); a wrong password costs one second.
Changing the password needs the current one, and the new key is sent
encrypted with the old one. Details: [Login and sessions](websocket-api.md#login-and-sessions).

Without TLS this protects the password against listening on the network,
not the session (whoever reads the cookie can use it while it lasts), and
not against an attacker who can change the traffic. Setting the first
password (and a new one after a button login) sends the new key
unprotected: do it from a network you trust.

Plain passwords (HTTP Basic, e.g. `curl -u :<password>`, older clients) are
still accepted by default (Settings → Password → "Allow plain passwords").
They are readable on the network, and the adapter takes about 0.2 seconds to
check one (it derives the key on its SHA accelerator; the last right one is
remembered, so following requests are fast). Switch
them off once all your clients use the new login.

A forgotten password: remove it with `password clear` on the serial
console, or [log in with the button](#push-button) and set a new one (not
on the Shield v5, whose button the firmware does not read yet).

## Factory reset

Settings → Factory reset, `POST /api/factory-reset` (`{}` or
`{"keep_wifi": true}`, with the password) or `factory-reset [keep-wifi]` on
the console deletes all settings: the password, the eBUS settings (address,
sending), the device bindings, MQTT (with the CA certificate), the automatic
update settings, your signing keys and, unless kept, the WiFi network. Then the adapter
restarts with the defaults (without WiFi: into the setup access point). The
firmware stays installed, and so does the record of a rolled-back firmware
(automatic updates keep skipping it). Refused during a firmware trial.

## Sending

Sending is **off** after installation. With sending off the TX pin is not
even configured, so the adapter cannot disturb the bus.

Enable it in the web interface (Settings → eBUS) or with
`openebus <adapter> config --tx on`. What happens then:

1. At every boot, the firmware first checks that the TX line is at the level
   it expects with the transmitter off. If not (wrong board file), sending
   stays unavailable and the status page says so ("TX at rest").
2. The TX pin is connected only once the bus signal is stable (5 `SYN`s
   within a second).
3. A `SYN` must then arrive within 0.5 s, proving the bus still works with the
   transmitter connected. Only then is "sending on" saved. Without a `SYN`,
   the adapter switches sending off, saves that, and restarts to release the
   pin.

Settings:

| Setting | Default | Meaning |
|---|---|---|
| master address | `ff` | own address; `ff` has the lowest priority, so the adapter yields to all heating devices |
| lockout | 3 | `SYN`s to wait after own bus access before the next (0–25) |
| retries | 3 | new attempts after lost arbitration |

Requests are processed one at a time; up to 8 wait in a queue. Each takes
about 30–70 ms on the bus. Telegrams sent by the adapter appear in the monitor
like all others.

The adapter does not answer requests addressed to it (it has no slave
function).

### Results of a send

| Result | Meaning |
|---|---|
| ok, with response | master-slave telegram answered |
| ok, without response | master-master or broadcast telegram delivered |
| `arbitration_lost` | another master won more often than `retries` allows |
| `access_timeout` | no bus access within 2 s (busy bus or no signal) |
| `collision` | a sent byte came back different |
| `no_ack` | the destination did not acknowledge (absent or wrong address) |
| `nak` | the destination rejected the command twice |
| `no_response`, `invalid_response`, `response_crc` | the slave's response was missing or broken |
| `tx_disabled` | sending is off |
| `queue_full` | more than 8 requests waiting |

## Firmware updates

Updates go over WiFi; USB is only needed for the first installation.

- **Web interface:** Update page, pick the `.bin` file.
- **Command line:** `tools/ota-update.sh <adapter>` builds the firmware,
  signs it (`SIGNING_KEY`, default the test key `firmware/keys/test.pem`) and
  uploads it (set `OPENEBUS_PASSWORD` once a password is set).

The adapter only accepts an image signed by a key it trusts, for the same
board and chip ([firmware-signing.md](firmware-signing.md)); unsigned or
wrongly signed images are refused (HTTP 400/403 right at the start, or a final `ERROR:` line: the signature
sector is the last 4096 bytes of the file, so a signature by an untrusted key
is only noticed once the whole image has arrived; the slot is then not
activated).
On a chip with Secure Boot enabled the image must in addition be signed by a
non-revoked key in the chip's eFuses (even with "Skip the signature check") and
must not have a lower `secure_version` than the eFuse counter
([firmware-signing.md](firmware-signing.md#what-the-firmware-does-on-a-secure-boot-chip)).
For an image you built yourself, the web interface offers "Skip the signature
check" and `NO_SIGNATURE_CHECK=1 tools/ota-update.sh <adapter>` does the same
(add `SIGNING_KEY=none` to upload it unsigned). The board and chip of an
openebus image are still checked, and the adapter then reports an unsigned, untrusted or
invalid signature. Any other ESP32-C3 app image is accepted as well; such a
foreign firmware has no way back over this path (recovery via USB). Such an
upload needs a press of the button on the adapter within 60 s after the
upload (see [Push button](#push-button); not possible on the Shield v5 for
now: use USB there, or sign your build with your own key, see
[Owner keys](firmware-signing.md#owner-keys)).

The image is written to the inactive app slot, its CRC-32 and signature are
checked, and only then is it activated and the adapter restarted. A new
firmware is on trial: it confirms itself after 60 s with WiFi and an eBUS
signal (each only if it was there before the update) and otherwise goes
back to the previous firmware by itself ([updates.md](updates.md#rollback)).
The status page shows a trial and the last rollback.

### Automatic updates from a server

The adapter can also fetch updates by itself ([updates.md](updates.md)): off
by default; on the Update page choose the channel (`release`, `beta`, `dev` or
another name), the update server (`http://host[:port]/path`) and how often to
check (1 to 168 hours), then switch it on. *Check now* only asks the server,
*Install* installs what it offers. Server updates must be signed by a trusted
key, must be newer than the running firmware (no downgrades) and belong to
the selected channel and board; an install waits while a WebSocket client is
sending on the eBUS. The server is preset to the project's update server
(GitHub Pages, channels `release` and `beta`); `http://` and `https://`
(TLS 1.3, the images are signed, so the certificate is not checked) both
work. The status page and `/status` show the last check and result.

To make an image by hand: `espflash save-image --chip esp32c3
target/riscv32imc-unknown-none-elf/release/openebus-firmware openebus.bin` in
`firmware/`, then `openebus image sign --key firmware/keys/test.pem
openebus.bin`.

## Counters

| Counter | Meaning |
|---|---|
| telegrams decoded | complete, valid telegrams |
| unanswered | commands nobody acknowledged (absent destination); normal on many buses, e.g. a controller asking for an optional module that is not installed |
| rejected | commands the receiver answered with NAK and that were not repeated successfully |
| failed | bytes between two `SYN`s that formed no valid telegram (collisions, noise) |
| receive errors | UART framing errors (signal quality) |
| sent ok / failed | own requests |
| arbitrations, SYNs missed | own bus access attempts; how often the address could not be sent in time |
| arbitration delay | measured time from the `SYN` start edge to the own address, target 4300–4360 µs |

## Troubleshooting

| Symptom | Likely cause |
|---|---|
| No bus signal although connected | wiring, or the board file's RX polarity is wrong (no `SYN` decoded) |
| Many receive errors | weak signal, loose contact, long unshielded wires near mains |
| "TX at rest" shows a mismatch | the board file's TX polarity does not match the hardware; sending stays off |
| Sending switched itself off after enabling | the transmit check found no `SYN` with the transmitter connected; see the log |
| `access_timeout` on every send | no bus signal, or the arbitration delay is outside the target (status page) |
| Web interface says it was not built into this firmware | the firmware was built without Node.js; install it and rebuild |
| The adapter restarts every 10 minutes | the saved network is unreachable: the setup access point is open in between |
