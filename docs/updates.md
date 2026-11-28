# Automatic updates from a server

Status: **design**, not implemented yet. The adapter can fetch signed firmware
images from an update server by itself. This is off by default; the user can
switch it on, pick a release channel, and optionally use their own server.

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
| `server` | none, or the build's `OPENEBUS_UPDATE_SERVER` | base URL, `http://host[:port]/path`; empty = the build's default |
| `interval_h` | 24 | hours between checks (1..168) |

Without a server (no default compiled in and none set) automatic updates
cannot be switched on; the API answers with an error and the web interface
says why. There is no official update server yet; `OPENEBUS_UPDATE_SERVER` is
empty until there is one.

A manual check (`POST /api/updates/check`) works with `auto` off too; it only
reports what is available. `POST /api/updates/install` installs the offered
update now (same checks as an automatic one).

## Server layout

A plain static file server is enough (any web server, a NAS, a directory
served by `python3 -m http.server`). Per board and channel:

```
<server>/<board>/<channel>/manifest.json
<server>/<board>/<channel>/<file>.bin
```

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
  "size": 933888,
  "crc32": 2750441296,
  "file": "openebus-ebus-v5-0.2.0.bin"
}
```

`file` is relative to the manifest's directory. The manifest is **not**
signed and only used to decide whether to download; every value that matters
is checked again in the signed image (board, channel, build time, secure
version) and the download is refused if they differ from the manifest.

`openebus image publish --server-dir <dir> <signed.bin>` (CLI) writes the
image and the manifest into that layout from the image's own metadata, so a
release is: build, sign with the release key, publish, copy the directory to
the server.

## What the adapter does

Every `interval_h` (first check a few minutes after boot, each with a random
offset of up to 10 % so many adapters do not all ask at once):

1. `GET <server>/<board>/<channel>/manifest.json`. Errors are logged and
   shown in the status (`last_check`, `last_error`), nothing else happens.
2. **Is it newer?** Only if the manifest's board is the running board and its
   `build_time` is later than the running firmware's (from the signed
   metadata), its `secure_version` not lower, and it fits the update slot.
   Otherwise: up to date.
3. With `auto` on (or on `install`): download `file` and feed it through the
   same update code as `POST /update`, always with
   `SignatureCheck::Required`: board and chip, size, a valid signature by a
   key the running firmware trusts. Additionally for server updates: the
   signed metadata must match the manifest, the channel must be the selected
   one, and the signed build time must be later than the running firmware's
   (**no downgrades from a server**, so a server cannot push an older, signed
   image with a known bug). A manual `POST /update` by the user may still
   downgrade.
4. Activate the new slot and restart. The new firmware confirms itself after
   it has run for a while (`CONFIRM_BOOT_AFTER`); with a rollback-capable
   bootloader a firmware that does not get that far is rolled back.

While the eBUS is busy sending for a client (an active WebSocket session that
sent in the last minute) the install is postponed to the next check.

The download uses plain HTTP: the signature protects integrity, and the
firmware has no secret to protect. HTTPS (TLS on the ESP32-C3) is a later
addition; until then hosts that only serve HTTPS (e.g. GitHub release
downloads) need a plain HTTP mirror or a local server.

## Status

`/api/status` gets an `updates` object:

```json
"updates": {
  "auto": false, "channel": "release", "server": "http://updates.example/openebus",
  "interval_h": 24,
  "last_check": 1795853000, "last_result": "up-to-date" | "available" | "installed" | "error",
  "last_error": null,
  "available": {"version": "0.2.0", "build_time": 1795900000, "channel": "release"}
}
```

`last_check` is Unix time if the adapter knows the time (from the server's
`Date` header), otherwise seconds since boot with `"clock": "uptime"`.

## Before switching it on by default

- Verify the rollback of the bundled bootloader
  ([development.md](development.md), open task): an automatic update that
  boots but never confirms must fall back to the previous firmware.
- An official server and an official release key.

## Code (planned)

| Where | What |
|---|---|
| `openebus-device/src/ota.rs` | the update core as a session (`feed`/`finish`) shared by upload and download; download policy (newer, same channel, matches manifest) |
| `openebus-device/src/updates.rs` | settings (validation, defaults), manifest parsing, the "is it newer" decision, schedule with jitter |
| `firmware/src/updates.rs` | HTTP client (embassy-net, DNS), the periodic task, NVS storage |
| `firmware/src/http.rs` | `/api/updates`, `/api/updates/check`, `/api/updates/install` |
| `firmware-ui` | update page: auto on/off, channel, server, check now, install |
| `openebus-cli` | `image publish` |
