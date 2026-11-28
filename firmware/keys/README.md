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

At most three keys can be trusted by one build (and sign one image).
