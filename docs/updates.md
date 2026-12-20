# Automatic updates from a server

Status: **implemented (HTTP and HTTPS)**. `http://` and `https://` servers
work (HTTPS needs the firmware's `tls` feature, on by default; without it an
`https://` server gives a clear error). Redirects are followed.
The adapter can fetch signed firmware images from an update server by itself.
This is off by default; the user can switch it on, pick a release channel,
and optionally use their own server.

Everything security-relevant rests on the image signature
([firmware-signing.md](firmware-signing.md)): the server and the connection to
it are not trusted. A server, or anyone in between, can at most withhold
updates or offer an image the adapter then refuses.

## Settings

Stored in NVS (own keys, next to the WiFi setup), changed with
`GET`/`POST /api/updates` (password protected like the other settings) and on
the web interface's update page. They survive firmware updates.

| Setting | Default | Meaning |
|---|---|---|
| `auto` | `false` | check and install updates by itself |
| `channel` | the running build's channel (`OPENEBUS_CHANNEL`, e.g. `release`) | which channel to follow: `release`, `beta`, `dev`, or any name of 1..15 characters `[a-z0-9-]` a server offers |
| `server` | the build's `OPENEBUS_UPDATE_SERVER`: the project's server `https://bseibold.github.io/openebus/updates` | base URL, `http://` or `https://host[:port]/path`; empty = the build's default |
| `interval_h` | 24 | hours between checks (1..168) |

Without a server (no default compiled in and none set) automatic updates
cannot be switched on; the API answers with an error and the web interface
says why. `server` and `channel` are stored as typed; an empty value means
"the build's default" (so a later firmware with another default is followed).
`interval_h` counts real hours; a test build can shorten the hour with
`OPENEBUS_UPDATE_HOUR_SECS` (see below). The project's update server is
GitHub Pages, filled by the release process and CI ([releases.md](releases.md)):
channels `release` and `beta` (signed offline with the release keys) and
`dev` (every change on `main` that passes CI, signed by CI with the dev key).
A development build follows `dev` by default; one built locally trusts the
dev key only if `firmware/keys/` has it (the default trusts every key there).

A manual check (`POST /api/updates/check`) works with `auto` off too; it only
reports what is available and answers with the `updates` object. `POST
/api/updates/install` installs the offered update now (same checks as an
automatic one; it asks the server first if no check has run yet) and answers
`202` at once: the download takes about 35 s, `updates.busy` shows
`"downloading"`, and the adapter restarts when it is done. Both answer `409`
while a check or download is running and `400` without a server.
`GET /api/updates` returns the `updates` object ([Status](#status)), `POST
/api/updates` takes any of `auto`, `channel`, `server`, `interval_h` (absent
fields stay, an empty string selects the default) and answers the new object
or `400 {"error": ...}`. Changes need the password, reading does not (as
`/api/status`).

Build-time defaults (environment of `cargo build`): `OPENEBUS_UPDATE_SERVER`
(default server URL, the project's GitHub Pages; set it empty for none), `OPENEBUS_CHANNEL` (default channel, as in the
image), and for tests `OPENEBUS_UPDATE_FIRST_CHECK_SECS` (first check after
boot, default 300) and `OPENEBUS_UPDATE_HOUR_SECS` (seconds per "hour" of
`interval_h`, default 3600, e.g. 60 to see an automatic update within
minutes).

## Server layout

A plain static file server is enough (any web server, a NAS, a directory
served by `python3 -m http.server`). Per board and channel:

```
<server>/<board>/<channel>/manifest.json
<server>/<board>/<channel>/<file>.bin
```

The project's server also holds what a first install over USB needs besides
the image (the web flasher and the downloads page take it from there;
adapters ignore it): `<server>/<board>/<channel>/boot-<board>-<version>.bin`
(bootloader and partition table) and `<server>/otadata-empty.bin`.

`manifest.json`:

```json
{
  "format": 1,
  "board": "ebus-v5",
  "channel": "release",
  "version": "0.2.0",
  "build_time": 1795853138,
  "secure_version": 0,
  "commit": "5b6ef7fc",
  "dirty": false,
  "size": 933888,
  "crc32": 2750441296,
  "file": "openebus-ebus-v5-0.2.0.bin"
}
```

`file` is relative to the manifest's directory. `build_time` is the commit
time, or with `dirty` (uncommitted changes; optional, default `false`) the
time of the build. The manifest is **not**
signed and only used to decide whether to download; every value that matters
is checked again in the signed image (board, channel, build time, secure
version) and the download is refused if they differ from the manifest.

`openebus image publish --server-dir <dir> <signed.bin>` (CLI) writes the
image and the manifest into that layout from the image's own metadata, so a
release is: build, sign with the release key, publish, copy the directory to
the server. It refuses an image without a valid signature block, writes the
image first and the manifest last (both atomically), and names the file
`openebus-<board>-<version>.bin`: a newer build of the same version replaces
the file and the manifest (a rebuild of the same commit).
`size` and `crc32` (zlib) are of the whole signed file. Files are made world
readable. Unknown manifest fields are ignored, `secure_version` is optional
(0).

## What the adapter does

Every `interval_h` (first check a few minutes after boot, each with a random
offset of up to 10 % so many adapters do not all ask at once):

1. `GET <server>/<board>/<channel>/manifest.json`. Errors are logged and
   shown in the status (`last_check`, `last_error`), nothing else happens.
2. **Is it newer?** Only if the manifest's board is the running board and its
   `build_time` is later than the running firmware's (from the signed
   metadata), its `secure_version` not lower, and it fits the update slot.
   A manifest that is not newer means "up to date". A manifest for another
   board or channel, a lower `secure_version` or an image that cannot fit
   are reported as an *error* (`last_result: "error"`, the reason in
   `last_error`) instead, because they point to a broken or malicious
   server (deviation from the first draft, which said "up to date").
3. With `auto` on (or on `install`): download `file` and feed it through the
   same update code as `POST /update`, always with
   `SignatureCheck::Required`: board and chip, size, a valid signature by a
   key the running firmware trusts. Additionally for server updates: the
   signed metadata must match the manifest, the channel must be the selected
   one, and the signed build time must be later than the running firmware's
   (**no downgrades from a server**, so a server cannot push an older, signed
   image with a known bug). A manual `POST /update` by the user may still
   downgrade.
4. Activate the new slot (as `New`) and restart. The new firmware is on trial
   and rolls back by itself unless it proves to work, see
   [Rollback](#rollback).

While the eBUS is busy sending for a client (an active WebSocket session that
sent in the last minute) an *automatic* install is postponed to the next check
(a manual install is not). The first check is `OPENEBUS_UPDATE_FIRST_CHECK_SECS`
(5 min) after boot plus up to 10 %; so are all later ones relative to
`interval_h`, and a shorter `interval_h` set by the user takes effect at once.

The client is a minimal HTTP/1.1 `GET` (`Connection: close`) over a TCP
socket with DNS (IPv4). It needs `200` and a `Content-Length`; **chunked
transfer encoding and compressed bodies are refused with a clear error**
(static file servers send `Content-Length`). **Redirects** (301, 302, 303,
307, 308 with a `Location`: absolute, `//host/...`, absolute path or relative)
are followed up to 3 times, also between `http://` and `https://` and to
another host or port (GitHub release downloads redirect to another host); the
signature protects the image whatever route it took. The response head may be
up to 6 KB. Timeouts: 15 s to connect, 20 s without data. The manifest may not
exceed 2 KB. The download must be
exactly `size` bytes; a `Date` header sets the clock for `last_check`.

### HTTP and HTTPS

`http://` and `https://` server URLs both work. The signature is what
protects the update, so HTTPS is only a way to reach hosts that serve
nothing else (e.g. GitHub release downloads) and the **server certificate is
not checked**:

| A man in the middle could... | without certificate check |
|---|---|
| serve a modified or foreign image | refused: signature by a trusted key |
| serve an image for another board or channel | refused: signed metadata |
| serve an older signed image (with a known bug) | refused: signed build time must be later, secure version not lower |
| withhold updates | possible (the adapter reports "up to date"); blocking the connection achieves the same with a check |
| see which board/channel is asked for | possible, harmless |

Not checking certificates means no root certificate bundle to keep up to
date and no need for the correct time (the adapter has no battery-backed
clock). The web server stays plain HTTP (see [adapter.md](adapter.md));
TLS there would cost about 40 KB RAM per connection and needs a certificate
browsers trust.

The client is written against the `hal::Network` trait
(`openebus-device/src/hal.rs`) that resolves a host name and turns scheme,
host and port into an `embedded-io-async` `Read + Write` stream; the
firmware's `Net` (`firmware/src/hal.rs`) returns plain TCP or, for
`https://`, TLS over the same socket.
Everything above the connector (HTTP, redirects, the update session) is shared.

TLS is the firmware feature `tls` (default on): embedded-tls 0.19 (TLS 1.3
only, client only, AES-128-GCM-SHA256, P-256, no allocator), by decision TLS
1.3 only: a server without it gives "TLS handshake failed (the server must
support TLS 1.3)" and needs `http://` or a mirror. The certificate chain is
not verified (`tls::Provider` without a CA; the image signature is what
authenticates an update), but the server name is sent (SNI; not for
an IP address as host). Random numbers come from the hardware RNG (a true RNG
while WiFi runs). The TLS buffers (16 KB + 256 B record read buffer, 2 KB write
buffer) are allocated when an `https://` connection opens and freed with the
connection; nothing is held between checks. Build without it with
`cargo build --release --no-default-features --features board-ebus-v5`.

## Status

`/api/status` gets an `updates` object:

```json
"updates": {
  "auto": false, "channel": "release", "server": "http://updates.example/openebus",
  "interval_h": 24,
  "last_check": 1795853000, "clock": "unix",
  "last_result": "up-to-date" | "available" | "installed" | "error" | null,
  "last_error": null,
  "available": {"version": "0.2.0", "build_time": 1795900000, "channel": "release"},
  "busy": null | "checking" | "downloading",
  "default_channel": "release", "default_server": "", "server_setting": ""
}
```

`last_check` is Unix time (`"clock": "unix"`) if the adapter has seen a
`Date` header from the server since boot, otherwise seconds since boot
(`"clock": "uptime"`); `null` before the first check. `server` and `channel`
are what is used, `server_setting` the stored value (empty: the build's
default), `default_*` the build's. The state is not stored: after a restart
`last_check`, `last_result` and `available` are empty (an installed update
shows as the new running build; `"installed"` is only visible until the
restart). `/status` has a one-line `updates:` summary.

## Rollback

The bootloader that espflash bundles does **not** roll back: it boots the
`otadata` entry with the highest sequence number whatever its state, so a new
firmware that hangs is reset by the watchdog and started again for ever
(measured with `test-hang-boot`). The firmware therefore rolls back by itself
(`firmware/src/rollback.rs`, decisions in `openebus-device/src/rollback.rs`).

The trial state is the `ota_state` of the booted slot's `otadata` entry (flash,
survives power loss). An update is activated as `New`.

1. Very early in `main` (flash and watchdog ready, before WiFi and anything
   else that can hang) the firmware reads the state of its slot:
   - `New`: first boot of an update. It is written back as `PendingVerify`
     and the trial starts.
   - `PendingVerify` (or `Invalid`/`Aborted`): this firmware started before
     and never confirmed itself, i.e. a watchdog reset, panic, power loss or
     restart during the trial. The other slot becomes the boot partition
     again (new `otadata` entry, state `Valid`) and the chip restarts. This
     only happens if the other slot holds a usable image (valid ESP image
     header and segments within the slot, openebus metadata for this board);
     otherwise the firmware stays, confirms itself and logs an error: it never
     bricks the adapter.
   - `Valid`, `Undefined`, or no entry for the slot (USB flashing erases
     `otadata`): no trial, the firmware is the boot firmware.
2. A separate task checks once a second (it runs independently of the WiFi
   setup, which may block in provisioning mode). The firmware is confirmed
   (`Valid`) when it has run for 60 s **and** WiFi was connected **and** an
   eBUS signal was seen, each only if it was there before the update: when
   the update is activated (`FlashSink::finish`, for `POST /update` and for
   server updates) the adapter saves its WiFi and eBUS state in a 20-byte
   record in RTC RAM (entry `TAG_ROLLBACK`, see [RTC memory](development.md#rtc-memory);
   survives the software restart and watchdog resets, not a power loss). Without a record (power loss, update by an older firmware) only
   the 60 s count.
3. Not healthy at the deadline (5 minutes of uptime, build time setting
   `OPENEBUS_TRIAL_DEADLINE_S`): rollback with the reason (`no WiFi
   connection`, `no eBUS signal`, both).
4. The rolled-back build is stored in NVS (`oe_rb_time`, `oe_rb_build`,
   `oe_rb_reason`). Automatic updates skip a manifest with that build time
   (log `was rolled back before`, result `up-to-date`); a manual `POST
   /update` or a USB flash of it is allowed and clears the mark when that
   build runs again. The mark also goes once a later build is confirmed
   (after its trial, or at boot if it is already confirmed): it would skip
   nothing then, and the status would show an old rollback.

`GET /api/status` shows `firmware.trial` (`null` or `{"deadline_s": seconds
left, "waiting_for": ["wifi", "ebus"]}`) and `firmware.last_rollback` (`null` or
`{"build", "reason"}`); the web interface shows a banner for both, `/status`
has `trial:` and `rolled back:` lines. "Dismiss" on the rollback banner (`POST
/api/rollback/dismiss`) hides it; the build is still skipped.

Limits:

- A crash before the early check (in `esp_hal::init`, the allocator, the
  flash or NVS setup) is not caught: the chip boot-loops until a USB flash. A
  rollback-capable ESP-IDF bootloader (`CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`,
  custom bootloader build) would also cover that; deferred. With such a
  bootloader the state machine here must change (the bootloader itself
  moves `New` to `PendingVerify`).
- During the trial the adapter refuses what would restart it or replace the
  firmware to fall back to: `POST /update`, `POST /api/reboot`, the WiFi
  settings (`POST /api/wifi`, `/api/wifi/forget`) and server installs (`POST
  /api/updates/install` answers 409; a scheduled install is skipped and
  happens at the next check). The answer is `409 Conflict` with "the new
  firmware is still being checked (at most N s more), try again afterwards"
  (`ERROR:` line for `/update`). A restart for another reason (power loss,
  crash, watchdog) still counts as a failure.
- eBUS "was present" is the driver's signal flag at activation time; a bus that
  was only briefly dead then does not demand a signal.
- The fallback check does not verify the signature (hashing takes seconds).

## Before switching it on by default

- Hardware watchdog: done (30 s, resets a hung firmware; see
  [adapter.md](adapter.md)).
- Rollback: done in the firmware, see above (host-tested; still to be tried on the bench with
  `test-hang-boot` and `test-no-health`, [development.md](development.md)).
- An official server and an official release key.

## Code

| Where | What |
|---|---|
| `openebus-device/src/ota.rs` | the update core as a session (`OtaSession`: `feed`/`finish`) shared by the upload (`receive`) and the download; `Source::Upload` / `Source::Server{manifest, channel}` with the download policy (signature required, image equals the manifest, selected channel, newer build, secure version not lower) |
| `openebus-device/src/updates.rs` | settings (validation, defaults), server URL, manifest, the "is it newer" decision, schedule with jitter, `Date` parsing, status types |
| `openebus-device/src/httpclient.rs` | request and response-head parsing of the client |
| `openebus-device/src/updates/` | `Updater` (state, settings in the HAL storage, check, install, catalog and definition downloads, the periodic task; `Host`, `Config`), `client` (the HTTP `get`) |
| `firmware/src/updates.rs`, `firmware/src/hal.rs` | the build's constants and the `static` updater, the device side of `Host`, the task; `Net` (TCP + DNS, TLS), NVS keys `oe_upd_auto`, `oe_upd_chan`, `oe_upd_srv`, `oe_upd_int` (a `u32`) |
| `openebus-sim` | the same updater on the host: plain http, a RAM slot, a reboot into the installed image (no trial), see [development.md](development.md#host-simulator) |
| `openebus-device/src/server.rs` | `/api/updates`, `/api/updates/check`, `/api/updates/install` (the firmware's part: `firmware/src/http.rs`) |
| `firmware-ui` | update page: auto on/off, channel, server, interval, check now, install |
| `openebus-cli` | `image publish` |

Measured: +60 KB image size for HTTP (937984 to 999424 bytes signed), about
30 KB/s download on an ESP32-C3 development board without eBUS hardware, RSA verification 145 ms.

HTTPS and redirects (same board): the signed image grows from 999424 to
1097728 bytes (+96 KB, the slot is 2031616 bytes); without `tls` the
redirect code alone costs about 8 KB. The TLS 1.3 handshake takes about 145 ms
(P-256 in software) and about 24 KB of heap; free heap is about 88 KB idle,
about 65 KB after the handshake, and 47 to 52 KB during an HTTPS download
(about 72 KB during a plain HTTP download). Download speed over TLS is about
45 KB/s. Checked against a local TLS 1.3 server with a self-signed
certificate, redirects https to http and http to https, and github.com
(handshake and HTTP 404); a TLS 1.2-only server is refused with the message
above.
