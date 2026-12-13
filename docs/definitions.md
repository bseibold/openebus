# Device definitions on the adapter

The adapter has only the general definitions built in (`openebus-library/
adapter.toml`: categories, standard eBUS messages). Device types (a Wolf CHA,
a BM-2, ...) come as **definition files**, signed like firmware images, and
are kept in the flash partition `defs` (184 KB). One bus rarely has more than
a handful of device types, so the adapter only holds those it needs.

```mermaid
flowchart LR
    toml["definitions/wolf/cha.toml"] -- "openebus definitions build<br/>(portable, signed)" --> file["wolf/cha.oedf"]
    file -- "update server<br/>or upload" --> fw["firmware"]
    fw -- "layout::generate<br/>(for its own memory layout)" --> part[("defs partition<br/>mapped into the address space")]
    part -- "used in place" --> lib["library = built-in base<br/>+ device tables"]
```

## Use

- Bind a device to a type (web page *Values* or `POST /api/devices`): a type
  that is not installed but in the catalog (`GET /api/library`, `installed`)
  is downloaded at once from the update server, else retried every 15
  minutes. Until then the device decodes with the general definitions only.
- `GET /api/definitions`: installed definitions (`name`, `title`, `slot`,
  `bytes`, `digest`), `missing` (bound but not installed), `problems` (last
  download error per type), `free` and `size` of the partition.
- `POST /api/definitions` (password): install the signed file in the body
  (`curl --data-binary @cha.oedf`). The same version again: `unchanged`.
- `POST /api/definitions/download` (password) `{"types": ["wolf/cha"]}`:
  fetch from the update server now (also newer versions of installed ones).
- `POST /api/definitions/remove` (password) `{"type": "wolf/cha"}`. Its space
  is free after the next restart.
- A factory reset removes all definitions.

The files are found at `<update server>/definitions/v1/<maker>/<type>.oedf`
(the update server of `GET /api/updates`, see [updates.md](updates.md)).
Only files signed by a key the adapter trusts for firmware are installed.

## Building and publishing

```sh
# all device files of definitions/, signed, plus index.json
openebus definitions build --key firmware/keys/test.pem --out-dir site/definitions/v1
# some
openebus definitions build --key release.pem --out-dir out wolf/cha wolf/bm-2
# check a file
openebus definitions verify --keys-dir firmware/keys out/wolf/cha.oedf
```

`index.json` lists the types (`name`, `title`, `description`, `file`,
`size`, `sha256`). The adapter does not need it (it knows the catalog of
types its firmware was built with), it is for people and tools.

## Formats

**Definition file** (`*.oedf`): the portable definition of one device type,
then one 4096-byte signature sector, the same as an image's
([firmware-signing.md](firmware-signing.md)) over SHA-256 of the data
(`openebus_image::blob`).

**Portable definition** (`ebus_decode::portable`): independent of any build:
`OEDF`, version, a string table (all names, units, texts), then the type's
messages and register sets with LEB128 numbers. Categories are referred to by
name, field ids are not in it. Reading checks every index and count, so a
broken file is an error, never a crash.

**Records in `defs`** (`openebus_device::defs`): each starts on a 4 KB
sector with a 128-byte header (`OEDT`, slot, sectors, layout key, table
length and root, sequence number, SHA-256 of the portable data, type name,
CRC) and the generated table behind it. Two state words in the header are
written once each without an erase: *complete* (the table is fully written)
and *obsolete* (replaced or removed). At boot, incomplete and obsolete
records and those of another layout are erased; of two complete records of
one type the newer wins.

**Generated table** (`ebus_decode::layout`): the firmware reads the portable
file and writes the decoder's own structures (`table::DeviceTable`: messages,
register sets, fields, labels, strings) for the address the record is
mapped to, children first, so the decoder uses them in place: no heap for
definitions. The table depends on the memory layout of this firmware build;
its *layout key* (sizes and offsets of the structures, compiler version,
built-in categories) is in the record header. A firmware update with another
layout drops the records, and the bound types are downloaded again.

Each record has a slot (0..31): its type index in the library is the number
of built-in types plus the slot, its field ids are `0x8000 + slot * 1024`
and up. The combined library (`table::Library::combine`) lists the device
messages before the general ones and merges register sets of the same
command.

Sizes on the ESP32-C3/C6 (32-bit): the CHA is 22.6 KB portable (26.7 KB
signed) and a 45 KB table (48 KB in flash); BM-2 and SM1 16 KB each. The
partition holds the bigger types four times over. Installing the CHA takes
0.6 s and about 40 KB of heap for a moment (the file, then the generator).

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
