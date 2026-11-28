# Firmware keys

Public keys (`<name>.pub`) that firmware builds may trust, see
[docs/firmware-signing.md](../../docs/firmware-signing.md).

## The test key

`test.key` / `test.pub` is the official **test key**. Its secret half is
committed on purpose, so anybody can sign with it. An image signed only with
the test key proves nothing about where it comes from. It exists so that every
build is signed and a fresh checkout works without any setup.

## Release keys

```sh
cargo run -p openebus-cli -- image keygen release --dir /safe/place
```

writes `release.key` (secret) and `release.pub`. Only `release.pub` is copied
into this directory and committed. The secret stays offline or becomes a CI
secret. (`.gitignore` here ignores every `*.key` except `test.key`, in case
one is generated in this directory by accident.)
