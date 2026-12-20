# Adapter API

The adapter offers a WebSocket API for programs (telegrams, sending,
settings) and a small HTTP API (status, settings, WiFi, password, updates).
The message types are defined in `openebus-api/src/lib.rs`; the Rust host
library `openebus` implements a client.

## WebSocket API

Endpoint: `ws://<adapter>/ws`, protocol version **1**.

- One JSON object per text frame, with a `"type"` field.
- Bus bytes are lowercase hex strings: a single byte as two digits (`"08"`),
  byte sequences as consecutive pairs (`"0d0100"`; empty: `""`).
- Timestamps (`ts`) are milliseconds since the adapter started.
- Up to 5 WebSocket clients at a time; another gets HTTP 503. The adapter
  serves 8 HTTP connections at once (WebSocket clients included), so 3 are
  always left for the web interface and API calls. A connection must send
  its request head within 5 s.
- WebSocket pings are answered. Clients should ping regularly (the host
  library does every 10 s) and treat 30 s without any message as a dead
  connection: an adapter that restarts or loses WiFi cannot send a close.

### Session

```mermaid
sequenceDiagram
    participant C as Client
    participant A as Adapter
    C->>A: WebSocket upgrade GET /ws
    A-->>C: hello (protocol, firmware, board, config, login_required)
    A-->>C: status (signal)
    opt password set and client wants to send or change settings
        C->>A: login_challenge
        A-->>C: challenge (scheme, iterations, salt, nonce)
        C->>A: login_proof (nonce, proof)
        A-->>C: config (or error unauthorized)
    end
    loop bus traffic
        A-->>C: telegram / bus_error / status
    end
    C->>A: send (id 7, dst, pb, sb, data)
    A-->>C: telegram (own, from the echo)
    A-->>C: result (id 7, ok, response)
```

### Client → adapter

| `type` | Fields | Answer |
|---|---|---|
| `send` | `id` (number, chosen by the client), `dst`, `pb`, `sb`, `data` (optional) | `result` with the same `id` |
| `get_config` | – | `config` |
| `set_config` | any of `address`, `tx_enabled`, `lockout`, `retries` | `config` with the new settings, or `error` |
| `login_challenge` | – | `challenge` |
| `login_proof` | `nonce`, `proof` (hex, see [Login and sessions](#login-and-sessions)) | `config` on success, `error` `unauthorized` otherwise |
| `login` | `password` (plain text; only if the adapter allows plain passwords) | as `login_proof` |

```json
{"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":""}
{"type":"get_config"}
{"type":"set_config","tx_enabled":true}
{"type":"login_challenge"}
{"type":"login_proof","nonce":"5f0c…","proof":"9a1e…"}
```

With a password set, `send` and `set_config` need a login first: on the
connection (`login_proof`, or `login`), or before it, by the upgrade request
(a session cookie, which the browser sends by itself, or HTTP Basic if
plain passwords are allowed). Otherwise they are answered with
`unauthorized`. Rights from a session cookie end with the session.

### Adapter → client

| `type` | Fields | When |
|---|---|---|
| `hello` | `protocol`, `firmware`, `board`, `config`, `login_required` | first message |
| `challenge` | `scheme`, `iterations`, `salt`, `nonce` | answer to `login_challenge` |
| `telegram` | `ts`, `src`, `dst`, `pb`, `sb`, `data`, `response`?, `unanswered`?, `rejected`? | every valid telegram, own ones included |
| `bus_error` | `ts`, `error`, `raw`? | bytes between two `SYN`s that formed no valid telegram |
| `result` | `id`, `ok`, `response`?, `error`? | outcome of a `send` |
| `config` | `address`, `tx_enabled`, `lockout`, `retries` | answer to `get_config`, `set_config`, `login`; also when settings change |
| `status` | `signal` | after `hello`, and when the bus signal appears or disappears |
| `missed` | `events` | the connection fell behind (a slow client, or the adapter was busy) and missed this many messages sent to all clients (`telegram`, `bus_error`, `status`, `config`); never a `result`: every accepted `send` gets exactly one |
| `error` | `error`, `message` | a client message could not be processed |

Fields marked `?` are left out when empty or false.

```json
{"type":"hello","protocol":1,"firmware":"0.2.0 (a1b2c3d4, committed 20261122-163212)","board":"eBUS Adapter Shield v5 (ESP32-C3)","config":{"address":"ff","tx_enabled":false,"lockout":3,"retries":3},"login_required":true}
{"type":"status","signal":true}
{"type":"telegram","ts":81234,"src":"30","dst":"08","pb":"50","sb":"22","data":"cc0c00","response":"5300"}
{"type":"telegram","ts":81530,"src":"10","dst":"76","pb":"07","sb":"04","data":"","unanswered":true}
{"type":"bus_error","ts":82011,"error":"command CRC mismatch (calculated 5e, received 99)","raw":"3008502203cc0c0099"}
{"type":"result","id":7,"ok":true,"response":"19012900400401600000"}
{"type":"result","id":8,"ok":false,"error":"no_ack"}
{"type":"error","error":"unauthorized","message":"login required"}
```

### Telegram fields

| Field | Meaning |
|---|---|
| `src` | sender (master address) |
| `dst` | destination: slave, master, or `fe` (broadcast) |
| `pb`, `sb` | primary and secondary command |
| `data` | command data (without length byte and CRC) |
| `response` | slave response data (master-slave telegrams; also accepted from a master that answers like a slave) |
| `unanswered` | nobody acknowledged the command |
| `rejected` | the receiver answered NAK and no repeat succeeded |

### Error codes

Used in `result.error` and `error.error`:

| Code | Meaning |
|---|---|
| `arbitration_lost` | lost arbitration more often than `retries` allows |
| `access_timeout` | no bus access within 2 s |
| `collision` | a sent byte came back different |
| `echo_timeout` | no echo of a sent byte |
| `no_ack` | no acknowledge from the destination |
| `nak` | the destination rejected the command (also after the repeat) |
| `invalid_ack` | neither ACK nor NAK received |
| `no_response` | no slave response |
| `invalid_response` | malformed slave response |
| `response_crc` | CRC error in the slave response |
| `tx_disabled` | sending is disabled in the settings |
| `queue_full` | this connection already waits for 4 results, or 8 requests from all connections are waiting |
| `own_address` | the destination is the adapter's own address |
| `invalid` | malformed message or invalid value |
| `unauthorized` | needs a login |

### Behaviour

- Requests are processed one at a time, in order, from a queue of 8 shared by
  all connections. Results go only to the connection that sent the request;
  telegrams, status and settings changes go to all.
- A client that does not read fast enough loses messages (the adapter does
  not block the bus for slow clients).
- `set_config` with `tx_enabled: true` returns at once; the transmit check
  runs afterwards. If it fails, the adapter saves `tx_enabled: false` and
  restarts; after reconnecting, the `hello` shows sending disabled.
- Settings: `address` must be a master address; `lockout` 0–25.

## HTTP API

| Method | Path | Password | Body / answer |
|---|---|---|---|
| GET | `/` and `/assets/...` | – | web interface |
| GET | `/status` | – | status as text |
| GET | `/api/status` | – | status as JSON (below) |
| GET | `/api/log` | – | buffered log as `text/plain` (below) |
| GET | `/api/login/challenge` | – | a login challenge `{"scheme", "iterations", "salt", "nonce"}` (409 without a password) |
| POST | `/api/login` | – | `{"nonce", "proof"}`, or `{"password"}` in plain text if allowed: a session cookie and `{"ok": true}`, or 401 (after a second) |
| POST | `/api/login/button` | – | starts a button login: a pending session cookie and `{"ok": true, "pending_s": 60}`; 409 `{"error", "wait_s"}` while the button waits for another login or a firmware upload (or without a password) |
| POST | `/api/logout` | – | ends the session (deletes the cookie) |
| POST | `/api/config` | yes | `{"tx_enabled": true, ...}` as in `set_config`; answers the new config |
| POST | `/api/wifi` | yes | `{"ssid": "...", "password": "..."}`; saves and restarts |
| POST | `/api/wifi/forget` | yes | restarts into the setup access point |
| POST | `/api/factory-reset` | yes | `{}` or `{"keep_wifi": true}`: deletes all settings, restarts (409 while a new firmware is on trial); see [adapter.md](adapter.md#factory-reset) |
| POST | `/api/password` | yes | set, change or remove the password, and `allow_plain`; see [Login and sessions](#login-and-sessions) |
| POST | `/api/reboot` | yes | restarts (409 while a new firmware is on trial) |
| POST | `/api/rollback/dismiss` | yes | hides `firmware.last_rollback` in the status; automatic updates still skip that firmware |
| GET | `/api/owner-keys` | – | the owner's signing keys: `{"slots": 3, "builtin": ["test"], "keys": [{"slot", "id", "name"}]}` |
| POST | `/api/owner-keys` | yes | `{"add": {"id": "<64 hex>", "name": "..."}}`: answers after a press of the button (403 without it within 60 s, 409 `{"error", "wait_s"}` while the button waits for something else), or `{"remove": <slot>}`; see [firmware-signing.md](firmware-signing.md#owner-keys) |
| GET | `/api/updates` | – | settings and state of the automatic updates (the `updates` object below) |
| POST | `/api/updates` | yes | `{"auto": false, "channel": "release", "server": "http://host/path", "interval_h": 24}`, any subset; answers the `updates` object, or 400 `{"error": ...}` (also: `auto` without a server) |
| POST | `/api/updates/check` | yes | asks the update server now; answers the `updates` object (409 if busy, 400 without server) |
| POST | `/api/updates/install` | yes | installs the offered update (checks first if needed); 202, then the adapter restarts. See [updates.md](updates.md) |
| POST | `/update?size=<bytes>&crc=<crc32>[&signature=skip]` | yes | firmware image as body (below) |
| GET | `/api/values[?lang=de]` | – | decoded values, categories and devices; see [standalone.md](standalone.md#values) |
| GET | `/api/library` | – | device types the update server offers and the installed ones: `{"types": [{"name", "title", "description", "installed"}], "catalog": true}` (`catalog` false: the server's list is unknown, only installed types) |
| GET | `/api/devices` | – | which device type is at which address: `[{"address": "08", "name": "heatpump", "type": "wolf/cha"}]` |
| POST | `/api/devices` | yes | the same, replaces all; 400 `{"error": ...}` if invalid |
| GET | `/api/mqtt` | yes | MQTT settings (without password) and state; see [standalone.md](standalone.md#mqtt) |
| POST | `/api/mqtt` | yes | any subset of the settings, `ca_cert` (PEM) included; body up to 8 KB; answers the same as GET, or 400 `{"error": ...}` |
| GET | `/ws` | – | WebSocket API |

"Password: yes" applies once a password is set: a session cookie (from
`POST /api/login`), or HTTP Basic authentication with any user name if
plain passwords are allowed, e.g.
`curl -u :secret -X POST http://<adapter>/api/reboot`.

### Login and sessions

The password never needs to cross the network. The adapter stores a key
`K` derived from it; definitions in `openebus-api/src/auth.rs` (Rust) and
`firmware-ui/src/lib/auth.ts` (web interface), with test vectors.

| Scheme | `K` |
|---|---|
| `pbkdf2` | PBKDF2-HMAC-SHA256(password as UTF-8, salt, iterations), 32 bytes. New keys: 10 000 iterations (accepted: 10 000–1 000 000), 16-byte salt |
| `sha256i` | passwords set by the first firmware versions: `h₁ = SHA256(salt ‖ password)`, `hᵢ = SHA256(hᵢ₋₁ ‖ salt ‖ password)`; works until the password is changed |

All binary values are lowercase hex in JSON. `‖` is concatenation, strings
are their ASCII bytes, `HMAC` is HMAC-SHA256.

- **Challenge** (`GET /api/login/challenge`, or WebSocket
  `login_challenge`): `{"scheme": "pbkdf2", "iterations": 10000, "salt":
  "…", "nonce": "…"}`. The 16-byte nonce is valid once, for a minute (at
  most four are outstanding).
- **Login**: `proof = HMAC(K, "openebus-login" ‖ nonce)`, sent as
  `{"nonce", "proof"}`. A wrong proof is answered after a second.
- **Session**: a successful HTTP login sets the cookie `oe_session` (128-bit
  random ID; `HttpOnly; SameSite=Strict; Path=/`). It ends after 30 minutes
  without requests or 12 hours after the login, at a logout, a restart, or
  when the password changes (except the session that changed it). At most
  four sessions; a new one replaces the least recently used. The status
  shows the request's own session: `"session": {"via": "password" |
  "button", "pending": false, "expires_s": 1790}` (or `null`).
- **Button login** (`POST /api/login/button`): a *pending* session cookie;
  a short press of the adapter's [push button](adapter.md#push-button)
  within 60 s activates it for 10 minutes (not extended by use). While one
  waits, every other button login is refused (409 with `wait_s`), so a
  press always confirms the login its user started; the status shows
  `button_pending_s` to everyone. The client polls `GET /api/status` until
  `session.pending` is false. A button session may set a new password
  without the old one (that is its purpose). On a board without a button
  the request is refused (409).
- **Password** (`POST /api/password`, one of):

  | Body | Allowed |
  |---|---|
  | `{"change": {"nonce", "iterations", "salt", "key", "mac"}}`: `key = K_new ⊕ HMAC(K_old, "openebus-key" ‖ nonce)`, `mac = HMAC(K_old, "openebus-change" ‖ nonce ‖ iterations (4 bytes, big endian) ‖ salt ‖ key)`, nonce from a challenge | always (proves the old password) |
  | `{"key": {"iterations", "salt", "key"}}`: `K_new` unprotected | no password set yet, a button session, or HTTP Basic |
  | `{"password": "new"}` in plain text (the adapter derives `K`, a few seconds) | as `key`, and only if plain passwords are allowed |
  | `{"remove": {"nonce", "proof"}}` (a login proof) or, as for `key`, `{"remove": {}}` | removes the password |
  | `{"allow_plain": false}` | with a password session too |

  A password session alone cannot change or remove the password: a stolen
  session cookie does not give the password away. `key`, `password` and
  `remove` answer 403 otherwise.
- **Plain passwords** (`allow_plain`, default on, in the status): HTTP
  Basic, plain `login` and `{"password": …}` send the password readable to
  anyone listening; switch them off once all clients use the challenge (the
  web interface, the CLI and the daemon do). The adapter derives the key on
  its SHA accelerator (ESP32-C3: 17 µs per iteration, about 0.2 s for
  10 000; `firmware/src/hwsha.rs`) and remembers the last plain password
  that matched, so only the first request pays it.

What is protected on a network without TLS: the password against passive
listening (not against a man in the middle, who can change the web
interface itself). Not protected: the session cookie (whoever reads it can
use the session while it lasts), and the new key when the first password
is set or after a button login (set it from a network you trust). From a
recorded login, guesses can be tested offline at the cost of the key
derivation per guess.

### Log

`GET /api/log` returns the adapter's log buffer: the last ~6 KB of log lines,
oldest first, `\n`-terminated, each with a timestamp (seconds since boot).
The buffer is kept in RAM that survives restarts (software and OTA restarts,
panics, watchdog resets), so it also shows what happened before the last
restart; it is cleared by a power-on reset. A line `--- boot N, reset reason
X, log kept ---` marks the start of each boot (timestamps restart at 0).
The response ends when the connection closes. It needs no password, like the
status and the log port; the log contains no passwords (WiFi and web
passwords are never logged), but it does show the network name, IP address
and (at debug level) bus telegrams.

```text
--- boot 4, reset reason CpuSw, log kept ---
   0.021 INFO  openebus-firmware 0.2.0-5-g5b6ef7fc-dirty (built 20261128-081200) on ...
  12.340 INFO  WiFi connected, ip 192.168.1.50
```

### Status JSON

```json
{
  "firmware": {"board": "ebus-v5", "version": "0.1.0", "channel": "release",
               "commit": "a1b2c3d4", "dirty": false, "build": "20261122-163212",
               "build_time": 1795809000, "time_kind": "commit", "secure_version": 0,
               "signature": {"signed_by": ["release"]},
               "secure_boot": {"enabled": false, "keys": [], "efuse_secure_version": 0,
                               "test_key": false, "image_signed_by_chip_key": null,
                               "dis_download_mode": false, "security_download": false,
                               "jtag": {"pad_disabled": false, "usb_disabled": false,
                                        "soft_disabled": false}}},
  "board": "eBUS Adapter Shield v5 (ESP32-C3)",
  "uptime_secs": 86400,
  "boot_id": "9f3a61c27be40d15",
  "wifi": {"ssid": "home", "ip": "192.168.1.50", "rssi": -61},
  "memory": {"heap_free": 79944, "heap_total": 139264, "heap_peak": 83712,
             "stack_total": 85040, "stack_peak": 16404, "ram_total": 409600,
             "image_size": 1566448, "slot_size": 1966080, "flash_size": 4194304},
  "config": {"address": "ff", "tx_enabled": true, "lockout": 3, "retries": 3},
  "bus": {"bytes": 4810233, "decoded": 182311, "unanswered": 20517, "rejected": 12,
          "failed": 3, "rx_errors": 0, "sent_ok": 412, "sent_failed": 2,
          "send_failures": {"arbitration_lost": 0, "access_timeout": 0,
            "collision": 0, "echo_timeout": 0, "no_ack": 0, "nak": 0,
            "invalid_ack": 0, "no_response": 2, "invalid_response": 0,
            "response_crc": 0},
          "arbitration_lost_rounds": 7, "arbitration_unseen_rounds": 0,
          "rx_dropped": 0, "decoder_missed": 0, "api_missed": 0, "signal": true,
          "arbitrations": 415, "syn_missed": 0,
          "arbitration_delay_us": [4318, 4324], "arbitration_target_us": [4300, 4360],
          "arbitration_histogram": {"start_us": 4290, "width_us": 2,
            "counts": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 12, 230, 160, 13, 0, 0, …],
            "below": 0, "above": 0},
          "arbitration_write_histogram": {"start_us": 4290, "width_us": 2, "counts": […], "below": 0, "above": 0},
          "arbitration_entry_histogram": {"start_us": 3900, "width_us": 10, "counts": […], "below": 0, "above": 0},
          "arbitration_others_histogram": {"start_us": 4250, "width_us": 4, "counts": […], "below": 0, "above": 0}},
  "password_set": true,
  "authorized": false,
  "session": {"via": "password", "pending": false, "expires_s": 1790},
  "allow_plain": true,
  "button_pending_s": null,
  "log_port": 3333,
  "tx_rest_ok": true,
  "updates": {"auto": false, "channel": "release", "default_channel": "release",
              "server": "", "server_setting": "", "default_server": "",
              "interval_h": 24, "last_check": null, "clock": "uptime",
              "last_result": null, "last_error": null, "available": null, "busy": null}
}
```

`boot_id` is a random number (16 hex digits) drawn at every boot: it differs
after a restart, even one a few seconds after the previous. A client that sees
it change knows the adapter restarted; `uptime_secs` alone leaves two quick
restarts unnoticed. Firmware without the field has no `boot_id`.

In `bus`, `send_failures` splits `sent_failed` by the final error of each
request (after its retries; the names are the `result` error codes).
`arbitration_lost_rounds` counts single arbitration rounds another master won
and `arbitration_unseen_rounds` rounds where the own address did not appear at
all (sent too late or the `SYN` missed), retried rounds included: a request
that wins at the second try still counts one lost round.

In `bus`, `arbitration_delay_us` is the range of the measured arbitration
delay (start edge of the own address echo after the `SYN` start edge, `null`
before the first), `arbitration_target_us` the window it should lie in.
`arbitration_histogram` is the distribution since boot: `counts[i]` delays in
`start_us + i·width_us` … `start_us + (i+1)·width_us`, `below`/`above` those
outside the bins. Two more histograms of the same form, all in µs after the
`SYN`'s start edge: `arbitration_write_histogram`, when the adapter wrote its
address (in the interrupt, right after the write: lateness of the adapter
itself), and `arbitration_entry_histogram`, when the receive interrupt
handled the `SYN` (the UART has the byte once it sampled the middle of the
stop bit, about 3960 µs after the start edge; up to tZmin the interrupt
waits, later the address goes out late or the `SYN` is missed), and
`arbitration_others_histogram`, when other masters started a telegram after
a `SYN` (the start edge of its first byte): where real devices start within
the window. The echo time also contains the delay of the interrupt that
timestamps the echo's start edge.

`updates` is the state of the automatic updates, see
[updates.md](updates.md#status): `last_result` is `"up-to-date"`, `"available"`
(then `available` has `version`, `build_time`, `time_kind`, `channel`), `"installed"` or
`"error"` (then `last_error`); `busy` is `"checking"` or `"downloading"`.

`firmware` comes from the signed build metadata of the image
([firmware-signing.md](firmware-signing.md)): `board` is the board id (the
top-level `board` is the display name). `version` is `git describe` style:
`0.2.0` only for the release commit (tag `v0.2.0`), `0.2.0-5-g34cad8f3`
five commits after it, `-dirty` for uncommitted changes (at most 31
characters). `build_time` (Unix seconds) and
`build` (the same as `YYYYMMDD-HHMMSS` UTC) are the commit time of a clean
build, or the time of the build for one with uncommitted changes; `time_kind`
says which (`"commit"` or `"build"`, the latter exactly when `dirty`).
`authorized` is true if the request may change settings (an active session,
the right password by HTTP Basic, or no password set); `session`,
`allow_plain` and `button_pending_s` are described under
[Login and sessions](#login-and-sessions). The
`secure_version` is the anti-rollback counter of the ESP app descriptor
(0 unless raised at build time). The
adapter checks its own image in flash once after boot (a few seconds, after
the network is up); `signature` is

| Value | Meaning |
|---|---|
| `"pending"` | check not finished yet |
| `{"signed_by": ["release", "test"]}` | names of all trusted keys with a valid signature; `["test"]` alone is the public test key: not an official release |
| `"unsigned"` | no signature block (e.g. plain `espflash flash` of an ELF) |
| `"untrusted"` | signed, but only by keys this firmware does not trust |
| `"invalid"` | a block by a trusted key does not verify, or the image layout is damaged (modified or damaged image) |
| `"mismatch"` | the image in flash is not the running firmware (not checked) |
| `"error"` | the image could not be read |

`secure_boot` is what the chip's eFuses say (read-only, read at each request;
the firmware never writes eFuses, see
[firmware-signing.md](firmware-signing.md#secure-boot-on-the-chip-optional)):

| Field | Meaning |
|---|---|
| `enabled` | `SECURE_BOOT_EN`: the chip only boots images signed by one of `keys` |
| `keys` | Secure Boot V2 key digests, one entry per digest slot with a key: `{"slot": 0, "digest": "<64 hex>", "revoked": false, "readable": true, "name": "release"}`. `digest` is the key id (as `openebus image key-id` prints it); `name` is the name of the firmware's trusted key or `"test"` for the public test key, else `null`; `readable: false`: the key block is read-protected (digest all zeros) |
| `efuse_secure_version` | anti-rollback counter (`SECURE_VERSION`, number of bits set, 0..16) |
| `test_key` | Secure Boot is on and the public test key is a non-revoked key of the chip: anybody can sign firmware for it (the web interface shows a warning) |
| `image_signed_by_chip_key` | Secure Boot on: the boot self-check found a valid signature by a non-revoked chip key in the running image (`false` would mean the bootloader refuses it); `null` if Secure Boot is off or the check is pending |
| `dis_download_mode`, `security_download`, `jtag` | `DIS_DOWNLOAD_MODE`, `ENABLE_SECURITY_DOWNLOAD`, and the JTAG disable bits (`DIS_PAD_JTAG`, `DIS_USB_JTAG`, `SOFT_DIS_JTAG` odd), for information |

A chip that has keys burned but `enabled: false` lists them too.

### Firmware upload

`POST /update?size=<bytes>&crc=<zlib CRC-32 of the image>` with the image
(`espflash save-image` output) as body. The answer is streamed as text lines:
`PROGRESS:<received>,<total>` while writing, then `DONE:...` or
`ERROR:...`. After `DONE`, the adapter closes the connection and restarts into the new
firmware; a client can stop reading at the `DONE`/`ERROR` line. With
`signature=skip`, an image not signed by a trusted key is followed by a
`CONFIRM:...` line, and the adapter waits up to 60 s for the button before
`DONE` (see [firmware-signing.md](firmware-signing.md#skipping-the-signature-check-manual-upload-only)).
`tools/ota-update.sh` does all of this (it signs the image first and, with
`OPENEBUS_PASSWORD`, logs in with the challenge and uploads with the session
cookie).

Optional `signature=skip` disables the signature check for this upload (any
other value: 400). An openebus image must still be for the same
board and chip; an image without the firmware block is accepted if it is an
ESP app image for this chip (a foreign firmware: no way back over OTA). The adapter logs a warning and reports the image as
`unsigned`/`untrusted`/`invalid` after the restart. See
[firmware-signing.md](firmware-signing.md#skipping-the-signature-check-manual-upload-only).

The image must be an openebus image signed by a key the running firmware
trusts (see [firmware-signing.md](firmware-signing.md)); `crc` is over the
signed file. The adapter checks the header before it writes anything and
answers with an HTTP error and a body `ERROR:<message>`:

| Status | Cause |
|---|---|
| 400 | not an openebus image, wrong board or chip, image larger than the update slot |
| 403 | image not signed: size not a multiple of 4096 (or under 8192 bytes) |

The signature sector is the last 4096 bytes of the file, so everything that
depends on it is only found at the end of the upload and reported as the final
`ERROR:` line of the stream (the new slot is not activated): `image is not
signed` (empty signature sector), `image is not signed by a trusted key`
(signed only by untrusted keys), `invalid signature, image modified or
damaged`.

## Host library

```rust
use openebus::{Client, Request};

let client = Client::connect("ws://openebus-a1b2c3/ws").await?;
// client.login("secret").await?;   // if a password is set
let response = client.send(Request::new(0x08, 0x07, 0x04, &[])?).await?;

let mut telegrams = client.telegrams();
while let Some(telegram) = telegrams.recv().await {
    println!("{telegram}");
}
```

`Client` also implements the `openebus::Adapter` trait, the interface
`openebus-daemon` uses (see [architecture.md](architecture.md#host-library-openebus)).
