# Firmware keys

Public keys (`<name>.pub.pem`) that firmware builds may trust, see
[docs/firmware-signing.md](../../docs/firmware-signing.md). Keys are RSA-3072
(e = 65537) in PEM format, the same as `espsecure.py generate_signing_key
--version 2 --scheme rsa3072` writes them: `<name>.pem` is the private key
(PKCS#1), `<name>.pub.pem` the public key (SPKI).

## The test key

`test.pem` / `test.pub.pem` is the official **test key**. Its private half is
committed on purpose, so anybody can sign with it. An image signed only with
the test key proves nothing about where it comes from. It exists so that every
build is signed and a fresh checkout works without any setup. Never burn its
key id into the eFuses of a Secure Boot device.

Its key id (SHA-256 of the key material, equal to
`espsecure.py digest_sbv2_public_key`):

```sh
cargo run -p openebus-cli -- image key-id firmware/keys/test.pub.pem
```

## Release keys

```sh
cargo run -p openebus-cli -- image keygen release --dir /safe/place
```

writes `release.pem` (private) and `release.pub.pem`. Only `release.pub.pem` is
copied into this directory and committed. The private key stays offline or
becomes a CI secret. (`.gitignore` here ignores every `*.pem` except
`test.pem` and `*.pub.pem`, in case one is generated in this directory by
accident.)

At most eight keys can be trusted by one build; one image carries at most
three signatures (and a chip with Secure Boot has three key slots).

## Using your own key

Anyone can run firmware that only trusts their own key; nothing on the chip
needs to change. Commands from the repository root:

1. Create the key pair, outside the repository:

   ```sh
   cargo run -p openebus-cli -- image keygen mine --dir ~/.openebus-keys
   ```

   This writes `mine.pem` (private, mode 0600) and `mine.pub.pem`. Keep a
   backup of `mine.pem`: without it, adapters running your firmware only
   accept updates over USB. (`espsecure.py generate_signing_key --version 2
   --scheme rsa3072` makes equivalent keys.)

2. Choose which keys your firmware trusts. `OPENEBUS_TRUSTED_KEYS` is a
   comma-separated list (at most eight) of key names from this directory
   and/or absolute paths to `<name>.pub.pem` files elsewhere:

   ```sh
   # only your own key: the adapter accepts updates signed by you, nothing else
   export OPENEBUS_TRUSTED_KEYS=$HOME/.openebus-keys/mine.pub.pem

   # your key and the official key(s): you can also install official images
   # over WiFi later (today the only official key is `test`; an official
   # release key will be added here as release.pub.pem)
   export OPENEBUS_TRUSTED_KEYS=$HOME/.openebus-keys/mine.pub.pem,test
   ```

   The key's name in the status page is the file name without `.pub.pem`.
   Without `OPENEBUS_TRUSTED_KEYS` a build trusts every `*.pub.pem` in this
   directory, i.e. the official keys only. The variable is read when the
   firmware is built; a change triggers a rebuild. (Write `$HOME`, not `~`,
   after the comma: the shell does not expand it there.)

   Trusting only your own key means only you can update that adapter over
   WiFi; anyone with USB access can still flash anything.

3. Sign with it: `SIGNING_KEY` selects the private key(s) for `cargo run`
   (USB, `tools/flash.sh`) and `tools/ota-update.sh`. Several keys,
   comma-separated, give one signature block each:

   ```sh
   cd firmware
   SIGNING_KEY=~/.openebus-keys/mine.pem cargo run --release           # USB
   SIGNING_KEY=~/.openebus-keys/mine.pem ../tools/ota-update.sh <adapter>   # WiFi
   ```

4. Switching an adapter over WiFi: the update must be signed by a key the
   *running* firmware trusts, so the first update from an official build is
   signed with both keys:

   ```sh
   SIGNING_KEY=firmware/keys/test.pem,$HOME/.openebus-keys/mine.pem \
     tools/ota-update.sh <adapter>
   ```

   After that, `mine.pem` alone is enough. The adapter's status page shows
   which keys signed the running firmware (`signed by mine`). Over USB no
   switching step is needed.

5. Check an image: `cargo run -p openebus-cli -- image show <image.bin>` lists
   its signature blocks with key ids; `image verify --trust
   ~/.openebus-keys/mine.pub.pem <image.bin>` checks it against your key.

For hardware-enforced Secure Boot the same key is used (its key id is the
eFuse digest); see [docs/firmware-signing.md](../../docs/firmware-signing.md).

## Definitions keys

`definitions/` holds the keys trusted for **device definitions** downloaded
from the update server (see [docs/definitions.md](../../docs/definitions.md)),
separate from the firmware keys: a definitions key cannot sign firmware, a
firmware key no definitions. `definitions/test.pem` is the definitions test
key, public on purpose like `test.pem`. Release builds trust the keys named
in `OPENEBUS_DEFINITIONS_KEYS` (the repository variable of that name, e.g.
`defs-1,defs-2`), never the test key; without the variable a build trusts
every `*.pub.pem` in `definitions/`. Owner keys are trusted for definitions
too. `defs-1` signs the definitions releases in the CI of openebus-definitions
(a GitHub secret there); `defs-2` is the backup. Files uploaded to the adapter (`POST /api/definitions`) need no
signature at all.
