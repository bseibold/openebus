# CI, reproducible builds and releases

How the code is checked on GitHub, how a firmware release is built and how
it gets signed, without a release key ever being online.

```mermaid
flowchart LR
    tag["tag v1.2.3"] --> ci["release workflow:<br/>reproducible build,<br/>provenance, draft release"]
    tag --> local["your computer:<br/>tools/repro-build.sh v1.2.3"]
    ci --> cmp{"SHA256SUMS<br/>equal?"}
    local --> cmp
    cmp -->|yes| sign["signing machine (offline):<br/>tools/release-sign.sh"]
    sign --> pub["upload signed images,<br/>publish the release"]
    pub --> pages["update server workflow:<br/>signature check,<br/>GitHub Pages"]
```

**Channels.** A stable tag (`v1.2.3`) builds every board twice, for the
channels `release` and `beta`, so adapters on beta get stable releases too
(an adapter accepts only images of its own channel). A pre-release tag
(`v1.2.3-beta.1`, a semver version with `-`) builds only `beta`, and the
GitHub release is marked as a pre-release. Images are named
`openebus-<board>-<version>-<channel>.bin`.

**The update server** is GitHub Pages:
`https://bseibold.github.io/openebus/updates/<board>/<channel>/manifest.json`
and the image next to it, the default server compiled into the firmware
(`OPENEBUS_UPDATE_SERVER`, see [updates.md](updates.md)). The workflow
`.github/workflows/pages.yml` rebuilds it whenever a release is published
(and by hand): `release` gets the newest stable release, `beta` the newest
release of all. It checks every image against the release keys
(`OPENEBUS_RELEASE_KEYS`) and stops at the first that is not signed by one,
so nothing unsigned or test-signed reaches an adapter. Automatic updates are
off on the adapters by default; the server is only the preset.

**The web flasher** is the start page of the same site
(`https://bseibold.github.io/openebus/`, made by
`tools/pages/build_flasher.py`): one install button per board and channel,
using [ESP Web Tools](https://github.com/esphome/esp-web-tools) (pinned
version, served from the site itself, no CDN). A USB install writes what
`tools/flash.sh` writes: bootloader and partition table at `0x0` (the
release's `boot-<board>-<version>.bin`, built with the images, unsigned like
any bootloader without Secure Boot), the signed image at `0x10000` and an
empty `otadata`, so the chip starts the new firmware; the settings stay
unless the user chooses to erase. After the install, the flasher sets up
the WiFi over Improv Wi-Fi ([adapter.md](adapter.md#serial-console)). The
installer puts the chip into download mode over USB by itself; holding the
button is only for a chip it cannot reach, and then the C3 stays in
download mode across the installer's reset (the strapping pins are read
only on power-on and RTC watchdog resets; esptool-js has no watchdog reset
for the C3), so the page says to replug it.
The development board `devkit-c3` appears on the page only if a build of it
is published (the release builds do not include it).

## CI (`.github/workflows/ci.yml`)

On every push to `main` and every pull request:

| Job | Checks |
|---|---|
| Host crates | `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test` of the workspace |
| Web interface | `npm run check`, `npm test`, `npm run build` |
| Firmware (one per board) | clippy and release build for `ebus-v5`, `ebus-c6`, `ebus-c5`; image signed with the test key (artifact); fails above 95% of the app slot |
| Reproducible build | `tools/repro-build.sh` of the v5 (pushes only): keeps the container build working |

The firmware jobs build like a developer does (no container), so they are
quick with the cache; their images are dev images (test key) and not
reproducible.

## Reproducible builds (`tools/repro-build.sh`)

The same commit gives byte-identical images on any machine:

```sh
tools/repro-build.sh v1.2.3                 # all boards → target/repro/<commit>/
tools/repro-build.sh HEAD ebus-v5           # one board
```

- Only committed files are built (`git archive` of the commit, never the
  working tree), at a fixed path (`/openebus`) in a container
  (`tools/repro/Containerfile`, podman or docker, always `linux/amd64`).
- Pinned: Rust (`firmware/rust-toolchain.toml`, the container image by
  digest), Node (checksum), espflash (version); crates and npm packages by
  `Cargo.lock` and `package-lock.json` (`--locked`, `npm ci`).
- The image's time is the commit time, as for every build of a clean
  checkout; the container has no `.git`, so the script passes commit and
  commit time as `OPENEBUS_COMMIT` and `OPENEBUS_COMMIT_TIME`, and the
  commit time also as `SOURCE_DATE_EPOCH` (the build time in the ESP-IDF app
  descriptor, set by `esp-bootloader-esp-idf`). A build with
  uncommitted changes gets the time of the build instead, is flagged dirty
  and labelled "built" (versus "committed") wherever the time is shown; it is
  not reproducible. Updates are ordered by it,
  so a dev and a release build of the same commit count as equal: an adapter
  on the dev build does not auto-update to the release build of that commit.
- The version is the commit's `git describe` (the archive has no tags: the
  script passes it as `OPENEBUS_DESCRIBE`): `1.2.3` for the tagged commit,
  `1.2.3-5-g34cad8f3` after it. So verifying needs the same tags: fetch
  them (`git fetch --tags`) before building a commit someone else built.
- Output: unsigned `openebus-<board>-<version>-<channel>.bin`, per board
  `boot-<board>-<version>.bin` (bootloader and partition table, for the web
  flasher) and `SHA256SUMS` over all of them. The signing script signs only
  the `openebus-*.bin`.
  `EXPECT=<SHA256SUMS>` compares with given checksums (exit code 1 if
  different).

Why the container: crate hashes and panic messages contain the absolute
source path (a build in another directory differs in code layout, not just
strings), and Cargo's `trim-paths` is not stable yet. The container also
fixes the toolchain versions. A build outside it (`cargo build`, CI's
firmware job) works the same but is not byte-identical: other path, and the
app descriptor's time is the wall time unless `SOURCE_DATE_EPOCH` is set. The first run builds the container image
(about 10 minutes); the crate and npm downloads are cached in the volumes
`openebus-cargo-registry` and `openebus-npm-cache` (checked against the
lock files, so the cache cannot change the result).

When updating Rust: change `firmware/rust-toolchain.toml` and the image in
`tools/repro/Containerfile` together (same version, new digest:
`docker buildx imagetools inspect rust:<version>-slim-trixie`).

## Release keys

Release images are signed with RSA-3072 keys whose private half never
leaves an offline machine. A release build trusts only the release keys,
never the test key (the workflow refuses that).

- **Two keys from the start**: `release-1` signs; `release-2` is a backup,
  stored elsewhere and never used. Release builds trust both. If
  `release-1` is lost or leaks, an update signed with `release-2` that trusts
  only `release-2` and a new key retires it on every adapter that installs
  it. An image carries at most three signatures, and an adapter with Secure
  Boot has only three eFuse key slots, so release keys are long-lived (a
  build itself may trust up to eight keys).
- **Storage**: the private keys on an encrypted medium, a second copy in
  another place (a safe). The machine that signs needs no network.
- **Making them** (on the offline machine):

  ```sh
  openebus image keygen release-1      # release-1.pem (secret), release-1.pub.pem
  openebus image keygen release-2
  ```

  Commit only `release-1.pub.pem` and `release-2.pub.pem` to
  `firmware/keys/`, and set the GitHub repository variable
  `OPENEBUS_RELEASE_KEYS` to `release-1,release-2`.

Alternatives if offline signing becomes a burden: a cloud KMS (AWS or GCP
support RSA-3072 PSS signatures; GitHub can authenticate by OIDC, so no
secret is stored) or a hardware token. Both need a signing step that sends
only the digest to the key (not implemented). A key stored as a GitHub
secret is not an option: whoever compromises the repository or a workflow
could sign firmware for every adapter.

## Making a release

Once, before the first release:

- generate the release keys on the offline signing machine (`openebus image
  keygen release-1`, and `release-2` as the backup, see [Release
  keys](#release-keys)) and commit only `firmware/keys/release-*.pub.pem`;
- set the repository variable `OPENEBUS_RELEASE_KEYS` (Settings → Secrets
  and variables → Actions → Variables), e.g. `release-1,release-2`: names
  of public keys, not a secret. The workflow refuses to run without it, and
  with the test key in it;
- optionally, protect the GitHub environment `release` (created by the first
  run) with a required reviewer, so a tag alone does not start a build;
- switch on GitHub Pages: Settings → Pages → Source "GitHub Actions" (the
  update server).

Then, for each release:

1. Set the version in `firmware/Cargo.toml`, commit, tag `v<version>` and
   push the tag. The release workflow (`.github/workflows/release.yml`, in
   the GitHub environment `release`) builds all boards with
   `tools/repro-build.sh` (channels `release` and `beta`, or only `beta` for
   a pre-release; trusting the release keys), records build provenance and
   creates a **draft** release with the unsigned images and `SHA256SUMS`.
2. On your computer, build the same tag and compare:

   ```sh
   gh release download v1.2.3 -p SHA256SUMS -D /tmp/ci
   OPENEBUS_CHANNEL=release,beta OPENEBUS_TRUSTED_KEYS=release-1,release-2 \
     EXPECT=/tmp/ci/SHA256SUMS OUT=release-v1.2.3 tools/repro-build.sh v1.2.3
   # a pre-release: OPENEBUS_CHANNEL=beta
   ```

   "identical" means the images are exactly what this source gives; the
   provenance (`gh attestation verify <image> --repo <owner>/openebus`)
   additionally shows that the release ones come from the workflow.
3. Copy the directory (your own build) to the signing machine and sign:

   ```sh
   tools/release-sign.sh release-v1.2.3 /media/keys/release-1.pem
   ```

   It checks the images against `SHA256SUMS`, signs each one and verifies
   the signature (`release-v1.2.3/signed/`). The signing machine has no
   network for `cargo run`: bring the `openebus` binary
   (`cargo build --release -p openebus-cli`, `target/release/openebus`) and
   set `OPENEBUS_CLI=<path>`.
4. Back online: replace the unsigned images of the draft with the signed
   ones (`gh release upload v1.2.3 release-v1.2.3/signed/* --clobber`) and
   publish the release. That starts the update server workflow, which puts
   the signed images on GitHub Pages; adapters with automatic updates on
   install them within their check interval.

What a signature then says: the image is the reproducible build of that
tag, checked by you on your own machine, and signed with a key that was
never online.
