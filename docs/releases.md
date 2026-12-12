# CI, reproducible builds and releases

How the code is checked on GitHub, how a firmware release is built and how
it gets signed, without a release key ever reaching GitHub; and how every
change on `main` becomes a dev image, signed by CI with a key of its own.

```mermaid
flowchart LR
    tag["tag v1.2.3"] --> ci["release workflow:<br/>reproducible build,<br/>provenance, draft release"]
    tag --> local["your computer, tools/release.sh:<br/>reproducible build"]
    ci --> cmp{"SHA256SUMS<br/>equal?"}
    local --> cmp
    cmp -->|yes| sign["sign with the release key<br/>(gpg, decrypted on demand)"]
    sign --> pub["upload signed images,<br/>publish the release"]
    pub --> pages["update server workflow:<br/>signature check,<br/>GitHub Pages"]
```

**Channels.** A stable tag (`v1.2.3`) builds every board twice, for the
channels `release` and `beta`, so adapters on beta get stable releases too
(an adapter accepts only images of its own channel). A pre-release tag
(`v1.2.3-beta.1`, a semver version with `-`) builds only `beta`, and the
GitHub release is marked as a pre-release. Images are named
`openebus-<board>-<version>-<channel>.bin`.

**Channel dev.** Every push to `main` that passes CI becomes a dev image of
every board (including `devkit-c3` and `devkit-c6`), signed by CI with the **dev key**
([below](#dev-key)). Dev builds trust the dev key and the release keys, so an
adapter on dev also takes release images (switching back works); release and
beta builds never trust the dev key, so a dev image (or a leaked dev key)
never reaches an adapter on release or beta. The images are not
reproducible builds (CI's normal build), and their version is the commit's
`git describe` (`0.2.0-5-g34cad8f3`).

**The update server** is GitHub Pages:
`https://bseibold.github.io/openebus/updates/<board>/<channel>/manifest.json`
and the image next to it, the default server compiled into the firmware
(`OPENEBUS_UPDATE_SERVER`, see [updates.md](updates.md)). The workflow
`.github/workflows/pages.yml` rebuilds it after CI passed on `main` and by
hand on `main` (`gh workflow run pages.yml --ref main`, which
`tools/release.sh` does after publishing a release; always from `main`:
GitHub Pages marks a deployment made from a tag as active but keeps serving
the previous one): `release` gets the newest stable
release, `beta` the newest release of all, `dev` the dev images of the
newest passed CI run on `main` (artifacts, kept 90 days: without a push for
that long the dev channel disappears at the next rebuild). It checks
release and beta images against the release keys (`OPENEBUS_RELEASE_KEYS`),
dev images against the dev keys (`OPENEBUS_DEV_KEYS`), and that every image
is of the channel it is published for; it stops at the first that fails, so
nothing unsigned, test-signed or dev-signed reaches an adapter on release or
beta. Without any image it still deploys the flasher page ("no firmware
published yet"). Automatic updates are
off on the adapters by default; the server is only the preset.

**The homepage** of the same site (`https://bseibold.github.io/openebus/`,
`tools/pages/build_home.py`) is for users: what openebus is, what it needs,
how to start, with links to the installer, the downloads, the documentation
and the 3D view of the Raspberry Pi Zero enclosure (`/enclosure/`,
`tools/pages/build_enclosure.py`, the files of
`hardware/rpi0-enclosure/enclosure.py --web` with three.js served from the
site). Developers get the source on GitHub and the Rust API documentation
(`/rust/`, `cargo doc` of the workspace). The pages share their look,
header and footer (`tools/pages/common.py`); they are in English and
German.

**The web flasher** is on `/install/` (`tools/pages/build_flasher.py`): one install button per board and channel,
(release, beta, dev) using [ESP Web Tools](https://github.com/esphome/esp-web-tools) (pinned
version, served from the site itself, no CDN). A USB install writes what
`tools/flash.sh` writes: bootloader and partition table at `0x0` (the
release's `boot-<board>-<version>.bin`, built with the images, unsigned like
any bootloader without Secure Boot; on the update server next to the image),
the signed image at `0x10000` and an empty `otadata` (`updates/otadata-empty.bin`), so the chip starts the new firmware; the settings stay
unless the user chooses to erase. After the install, the flasher sets up
the WiFi over Improv Wi-Fi ([adapter.md](adapter.md#serial-console)). The
installer puts the chip into download mode over USB by itself; holding the
button is only for a chip it cannot reach, and then the C3 stays in
download mode across the installer's reset (the strapping pins are read
only on power-on and RTC watchdog resets; esptool-js has no watchdog reset
for the C3), so the page says to replug it.
The same files for flashing by hand, with checksums, are on `/downloads/`
(`downloads_page()` in the same script; [manual-flashing.md](manual-flashing.md)),
with the STL and STEP files of the Raspberry Pi Zero enclosure
(`hardware/rpi0-enclosure/`, `PARTS` in `tools/pages/build_enclosure.py`;
the 3D view links to them too).
The development boards `devkit-c3` and `devkit-c6` appear on the page only if a build of them
is published: the dev builds include them, the release builds do not.

**The documentation** is on the same site
(`https://bseibold.github.io/openebus/docs/`): the user documentation
(`docs/introduction.md` as its start page, the user guides in `docs/` and
the READMEs of the daemon and the device library) as one book (`tools/pages/build_docs.py`, [mdBook](https://rust-lang.github.io/mdBook/)
with mdbook-mermaid for the diagrams, mermaid.js served from the site). It is
rebuilt with the site, so it follows `main`: a documentation change is
online once CI passed. Links between the files become links between the
pages; links to other files of the repository go to GitHub. A new file in
`docs/` needs an entry in `CHAPTERS` of the script.

## CI (`.github/workflows/ci.yml`)

On every push to `main` and every pull request:

| Job | Checks |
|---|---|
| Host crates | `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test` of the workspace |
| Web interface | `npm run check`, `npm test`, `npm run build`; the build is the artifact the firmware jobs embed |
| Firmware (one per chip) | after the web interface: clippy and release build of the chip's boards one after the other, sharing the compiled dependencies (ESP32-C3: `ebus-v5`, `devkit-c3`; C6: `ebus-c6`, `devkit-c6`; C5: `ebus-c5`) as dev builds (channel `dev`, trusting the dev and release keys), with the web interface of the job above (`OPENEBUS_SKIP_UI`); the unsigned images and boot files (artifact per chip); fails above 95% of the app slot |
| Sign dev images | pushes to `main` only, after all other jobs passed, in the environment `dev`: signs the images with the dev key, checks them (artifact `dev-images`, 90 days); then the update server workflow publishes them |
| Reproducible build | `tools/repro-build.sh` of the ESP32-C3 boards (`ebus-v5`, `devkit-c3`, one after the other; pushes only): keeps the container build working |

The firmware jobs build like a developer does (no container), so they are
quick with the cache; their images are not reproducible. Without the
repository variables (`OPENEBUS_DEV_KEYS`, `OPENEBUS_RELEASE_KEYS`) they
trust every key in `firmware/keys/` (the test key too) and nothing is
signed.

## Reproducible builds (`tools/repro-build.sh`)

The same commit gives byte-identical images on any machine:

```sh
tools/repro-build.sh v1.2.3                 # all boards → target/repro/<commit>/
tools/repro-build.sh HEAD ebus-v5           # one board
```

- Only committed files are built (`git archive` of the commit, never the
  working tree; the `definitions` submodule at the commit it records, from
  its checkout: `git submodule update --init`), at a fixed path (`/openebus`) in a container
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
reaches GitHub: it is kept encrypted with gpg and decrypted only for
signing, on your computer. A release build trusts only the release keys,
never the test key or a dev key (the workflows refuse that).

- **Two keys from the start**: `release-1` signs; `release-2` is a backup,
  stored elsewhere and never used. Release builds trust both. If
  `release-1` is lost or leaks, an update signed with `release-2` that trusts
  only `release-2` and a new key retires it on every adapter that installs
  it. An image carries at most three signatures, and an adapter with Secure
  Boot has only three eFuse key slots, so release keys are long-lived (a
  build itself may trust up to eight keys).
- **Storage**: `release-1` encrypted with gpg on the computer you release
  from (`~/.config/openebus/release-1.pem.gpg`, the default of
  `tools/release.sh`); `tools/release.sh` decrypts it into a pipe for the
  signing and never writes it decrypted to a file. `release-2`, the backup,
  is not on that computer: encrypted on a USB stick in another place (a
  safe), with a second copy of `release-1`. Weaker than an offline signing
  machine: while it signs, the key is in the memory of an online computer;
  a strong gpg passphrase and an up-to-date computer matter.
- **Making them**, in a directory in memory (`$XDG_RUNTIME_DIR`, not on
  disk):

  ```sh
  cd "$XDG_RUNTIME_DIR"
  openebus image keygen release-1      # release-1.pem (secret), release-1.pub.pem
  openebus image keygen release-2
  gpg --symmetric --cipher-algo AES256 release-1.pem    # release-1.pem.gpg; or --encrypt -r <you>
  gpg --symmetric --cipher-algo AES256 release-2.pem
  mkdir -p ~/.config/openebus && mv release-1.pem.gpg ~/.config/openebus/
  # release-2.pem.gpg and a copy of release-1.pem.gpg to the USB stick
  shred -u release-1.pem release-2.pem
  ```

  Commit only `release-1.pub.pem` and `release-2.pub.pem` to
  `firmware/keys/`, and set the GitHub repository variable
  `OPENEBUS_RELEASE_KEYS` to `release-1,release-2`. A key that exists
  unencrypted already: encrypt it the same way and `shred` the plain file.

### Dev key

The dev images are signed by CI, so the dev key's private half is a GitHub
secret: whoever compromises the repository or a workflow on `main` can sign
dev firmware. That reaches only adapters someone put on the dev channel
(they trust it); release and beta builds never do, and the release and Pages
workflows refuse a key list that names a dev key as a release key.

- Make it on any machine (`openebus image keygen dev-1`), commit
  `firmware/keys/dev-1.pub.pem`, set the repository variable
  `OPENEBUS_DEV_KEYS` to `dev-1`.
- Create the GitHub environment `dev` (Settings → Environments), deployment
  branches: only `main`; add the environment secret `OPENEBUS_DEV_KEY` with
  the content of `dev-1.pem`; then delete `dev-1.pem` (a new key is cheap:
  only dev builds trust it).
- A dev build trusts the dev key and both release keys. A build without
  `OPENEBUS_TRUSTED_KEYS` (a local one) trusts every key in `firmware/keys/`:
  the test key, the dev key and the release keys.

Alternatives if offline signing becomes a burden: a cloud KMS (AWS or GCP
support RSA-3072 PSS signatures; GitHub can authenticate by OIDC, so no
secret is stored) or a hardware token. Both need a signing step that sends
only the digest to the key (not implemented). A key stored as a GitHub
secret is not an option: whoever compromises the repository or a workflow
could sign firmware for every adapter.

## Making a release

Once, before the first release:

- generate the release keys and store them encrypted (`openebus image
  keygen release-1`, and `release-2` as the backup, see [Release
  keys](#release-keys)) and commit only `firmware/keys/release-*.pub.pem`;
- set the repository variable `OPENEBUS_RELEASE_KEYS` (Settings → Secrets
  and variables → Actions → Variables), e.g. `release-1,release-2`: names
  of public keys, not a secret. The workflow refuses to run without it, and
  with the test key in it;
- optionally, protect the GitHub environment `release` (created by the first
  run) with a required reviewer, so a tag alone does not start a build;
- switch on GitHub Pages: Settings → Pages → Source "GitHub Actions" (the
  update server); in Settings → Environments → `github-pages`, deployment
  branches and tags: "Selected", only the branch `main`;
- the dev key and the environment `dev` ([Dev key](#dev-key)).

Then, for each release:

1. Set the version in `firmware/Cargo.toml` (exactly the tag without `v`,
   e.g. `0.2.0` or `0.2.0-beta.1`), commit, push `main`, tag `v<version>`
   and push the tag. The release workflow (`.github/workflows/release.yml`,
   in the GitHub environment `release`) builds all boards with
   `tools/repro-build.sh` (channels `release` and `beta`, or only `beta` for
   a pre-release; trusting the release keys), records build provenance and
   creates a **draft** release with the unsigned images and `SHA256SUMS`.
2. When the draft is there, on your computer:

   ```sh
   tools/release.sh v0.2.0              # or --dry-run first: stops before uploading
   ```

   It does the rest and stops at the first problem:
   - checks the tag against `firmware/Cargo.toml` and that the release is
     still a draft;
   - builds the same tag reproducibly (`tools/repro-build.sh`, the same
     channels and keys as the workflow) and compares with the draft's
     `SHA256SUMS`: "identical" means the images are exactly what this source
     gives;
   - checks the build provenance of each image (`gh attestation verify`: it
     comes from the release workflow of this repository);
   - signs the images with `release-1` (gpg asks for the passphrase once)
     and checks each signed image: signed by a release key, exactly the
     built image with the signature after it, version and commit of the tag,
     not dirty, the channel of its name;
   - writes a draft of the release notes (`target/release-<tag>/notes.md`,
     `tools/pages/release_notes.py`: install, boards, verifying, the commits
     since the previous tag as a starting point) and opens it in `$EDITOR`;
     `--notes <file>` gives your own;
   - asks, then replaces the draft's images with the signed ones, sets the
     notes and publishes;
   - starts the update server workflow on `main`, waits for it and checks that the update server offers the
     new version for every board and channel.

   Needs `gh` (logged in), `gpg`, `jq`, podman or docker. Signing on an
   offline machine instead: `tools/release-sign.sh` signs a directory of
   images there; build and compare with `tools/repro-build.sh` (`EXPECT=`),
   upload with `gh release upload <tag> signed/* --clobber`, publish by
   hand and start the update server: `gh workflow run pages.yml --ref
   main`.

What a signature then says: the image is the reproducible build of that
tag, checked by you on your own computer, and signed with a key that never
reached GitHub.
