# Device definitions on the adapter

The adapter has only the general definitions built in (`openebus-library/
adapter.toml` with `base/`: categories, standard eBUS messages). Device
types (a Wolf CHA, a BM-2, ...) come as **definition files** and are kept in
the flash partition `defs` (184 KB). One bus rarely has more than a handful
of device types, so the adapter only holds those it needs.

The device files are written and released in their own repository,
[openebus-definitions](https://github.com/bseibold/openebus-definitions),
independent of the firmware: a new or corrected device type needs no
firmware release, and a firmware release needs no definitions release.

```mermaid
flowchart LR
    toml["openebus-definitions:<br/>wolf/cha.toml"] -- "definitions release<br/>(openebus definitions build, signed)" --> file["wolf/cha.oedf"]
    file -- "update server" --> fw["firmware"]
    own["your own file<br/>(signed or not)"] -- "upload" --> fw
    fw -- "check, copy" --> part[("defs partition<br/>mapped into the address space")]
    part -- "read in place" --> lib["library = built-in base image<br/>+ device images"]
```

## Use

- Bind a device to a type (web page *Values* or `POST /api/devices`): a type
  that is not installed is downloaded at once from the update server, else
  retried every 15 minutes. Until then the device decodes with the general
  definitions only.
- `GET /api/library`: the types the update server offers (its `index.json`,
  fetched when asked for and kept for 6 hours) and the installed ones, each
  with `installed`; `catalog` is false while the server's list is unknown
  (no server, not reachable: then only the installed types).
- `GET /api/definitions`: installed definitions (`name`, `title`, `slot`,
  `bytes`, `digest`), `missing` (bound but not installed), `problems` (last
  download error per type), `free` and `size` of the partition.
- `POST /api/definitions` (password): install the file in the body (`curl
  --data-binary @cha.oedf`), signed or not. The same version again:
  `unchanged`.
- `POST /api/definitions/download` (password) `{"types": ["wolf/cha"]}`:
  fetch from the update server now (also newer versions of installed ones).
- `POST /api/definitions/remove` (password) `{"type": "wolf/cha"}`. Its space
  is free after the next restart.
- A factory reset removes all definitions.

The files are found at `<update server>/definitions/v1/<maker>/<type>.oedf`,
the list at `<update server>/definitions/v1/index.json` (the update server of
`GET /api/updates`, see [updates.md](updates.md)). The update server is
GitHub Pages; it serves the newest release of the definitions repository to
adapters on every channel.

## Signatures

Definitions hold no code: a definition image is data the firmware checks
before it uses it (`Image::check`: bounds of every section and reference).
So:

- **Uploaded** files (`POST /api/definitions`) are accepted signed or not:
  the user chose the file, the request needs the password (if one is set).
- **Downloaded** files must be signed by a **definitions key**. The
  downloads use HTTPS without certificate checks (the adapter has no CA
  store), so the signature is what proves the file comes from the project:
  it stands in for TLS. Definitions keys are separate from the firmware
  keys (`firmware/keys/definitions/`, `OPENEBUS_DEFINITIONS_KEYS`): a
  definitions key cannot sign firmware. Owner keys
  ([firmware-signing.md](firmware-signing.md#owner-keys)) are trusted for
  definitions too.

The index is not signed: it only lists what can be downloaded.

## Building

The `openebus` command line tool (`openebus-cli`) builds and checks the
files, from a checkout of the definitions repository:

```sh
# check every device file: valid image, no two values with one name
openebus definitions check
# unsigned files to upload to an adapter
openebus definitions build --out-dir out wolf/cha
# all device files, signed, plus index.json (what a release publishes)
openebus definitions build --key defs-1.pem --out-dir out/v1
# check a file's signature
openebus definitions verify --keys-dir firmware/keys/definitions out/v1/wolf/cha.oedf
```

Without `--base` the general files of the definitions directory
(`categories.toml`, `standard/*.toml`) are the base the device files build
on; a device image holds only its own messages and registers, and its own
copies of the categories it uses (matched by name with the adapter's).
`index.json` lists the types (`name`, `title`, `description`, `file`,
`size`, `sha256`).

## Releases

The definitions repository releases on its own (its `RELEASING.md`): a tag
checks and builds every device file in CI, signed with the definitions key
`defs-1` (a secret of that repository's `release` environment), checks the
signatures and publishes `openebus-definitions-<version>.tar.gz`
(`v1/<maker>/<type>.oedf`, `v1/index.json`). Unlike the firmware release
key, the definitions key is kept on GitHub: a definition file holds no
code, so a stolen key could at worst make adapters decode wrongly, which an
upload can as well. This repository's update server workflow runs daily
(also after every CI run on main, or by hand: `gh workflow run pages.yml
--ref main`); it takes the newest definitions release, checks every signature against `OPENEBUS_DEFINITIONS_KEYS` and
serves it below `definitions/`.

The contract between the two repositories is the image format (`OEDI`
version 1, the `v1/` in the paths) and the category names. A new image
format means a new path (`v2/`), served next to `v1/` for as long as
firmware that reads only `v1` is in use.

## Formats

**Definition image** (`ebus_decode::image`, `OEDI` version 1): one format
for the definitions everywhere, independent of the compiler and the build.
The built-in general definitions are one (`openebus_library::BASE`), every
device type is one, and the daemon decodes with one written from its TOML
files. It is a header (magic, version, offset and count of 13 sections) and
the sections: device types, categories, strings (UTF-8, by 16-bit index),
fields (16 bytes each), labels, register entries, entry groups, register
sets, messages, patterns, factors, replacement values. Numbers are
little-endian and unaligned; records refer to each other by index. The
decoder reads an image where it is (flash or a `Vec`) with every access
bounds-checked; `Image::check` validates all references and strings once,
when a file is installed, so a broken file is refused, and even an unchecked
one can only decode wrongly, never crash.

Equal label lists, entry lists and group lists are stored once, so the read
(`50 22`) and the write (`50 23`) command of a Wolf register share their
fields and so their field ids.

**Definition file** (`*.oedf`): the image of one device type (its own
messages and registers, without the general ones), then one 4096-byte
signature sector, the same as an image's
([firmware-signing.md](firmware-signing.md)) over SHA-256 of the data
(`openebus_image::blob`).

**Records in `defs`** (`openebus_device::defs`): each starts on a 4 KB
sector with a 128-byte header (`OEDT`, slot, sectors, image format, image
length, sequence number, SHA-256 of the image, type name, CRC) and the image
behind it, byte for byte as in the file. Two state words in the header are
written once each without an erase: *complete* (the image is fully written
and read back) and *obsolete* (replaced or removed). At boot, incomplete and
obsolete records and those of another image format are erased; of two
complete records of one type the newer wins.

**The library** (`table::Library::new`): the base image and the images of
the records in slot order. Types, categories and field ids are numbered
over the images when the library is built (categories by name: a device
image's own categories that the base has are the base's); type and field
numbers are in the images' order, so they are stable as long as the
installed types are. The device messages are tried before the general ones;
register sets of the same command are searched together (by address, then
by the address's type, then for any address).

Sizes: the CHA image is 20.9 KB (25.0 KB signed, 9.7 KB gzipped; 24 KB in
flash), BM-2 7.5 KB, SM1 7.0 KB, the base 3.4 KB. The partition holds the
bigger types seven times over. Installing a type only verifies the signature
and checks the image: it takes the file in memory for a moment.

## Partition table

The layout came with this change (before: slots of 1984 KB, `otadata` at
0x200000, no `defs`). The firmware converts an adapter with the old table
by itself (`firmware/src/migrate.rs`, `openebus_device::migrate`), once the
new firmware is confirmed:

- running in the old `ota_1`: it copies itself to `ota_0` (the same address
  in both tables), marks it valid and restarts;
- running in `ota_0`: it erases `otadata` and the space of `defs`, writes
  `otadata` with only its own slot valid, then the new table, and restarts.

Not while an update or definition install is running. A power loss during
the copy leaves the old table and the old `ota_1`; while writing the table
the bootloader may find no valid table: then the adapter needs a USB flash.
