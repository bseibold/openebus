# Device definitions

Telegrams are bytes; definitions say what they mean. openebus keeps this
knowledge on the host, in TOML files read by `ebus-decode` and used by
`openebus-daemon`. This guide explains how the files fit together and how to
add or improve definitions. The full format reference is the crate
documentation at the top of `ebus-decode/src/lib.rs`.

## Files

```mermaid
flowchart TB
    inst["definitions.toml<br/>(your installation)"]
    subgraph lib["definitions/ (device library)"]
        cat["categories.toml"]
        std["standard/ebus.toml"]
        cha["wolf/cha.toml"]
        bm2["wolf/bm-2.toml"]
        mm["wolf/mm.toml"]
    end
    inst -- "include" --> cat
    inst -- "include" --> std
    inst -- "08 = wolf/cha" --> cha
    inst -- "30, 35 = wolf/bm-2" --> bm2
    inst -- "51 = wolf/mm" --> mm
```

- The **device library** (`definitions/` in this repository) has one file
  per device type, one folder per manufacturer, plus files that apply to all
  installations: `categories.toml` (display groups) and `standard/ebus.toml`
  (standard eBUS messages). See [definitions/README.md](../definitions/README.md)
  for the devices covered.
- The **installation file** (`definitions.toml`, next to the daemon's
  configuration) says which device type sits at which bus address, and can
  add or override anything:

```toml
library = "/path/to/openebus/definitions"
include = ["categories", "standard/ebus"]

[devices]
08 = { name = "heatpump", type = "wolf/cha" }
30 = { name = "controller", type = "wolf/bm-2" }
35 = { name = "controller", type = "wolf/bm-2" }
51 = { name = "heating_circuit", type = "wolf/mm" }
```

The `name` becomes the device name in the web UI, the InfluxDB measurement
and the MQTT topic (`ebus/heatpump/outside_temp`).

## How a telegram is decoded

```mermaid
flowchart TD
    t["Telegram 30 → 08, 50 22, data cc 0c 00, response 53 00"] --> m{"a message matches?<br/>(installation, device files, includes)"}
    m -- yes --> f["read its fields"]
    m -- no --> r{"a register set matches<br/>pb/sb and prefix?"}
    r -- yes --> k["key 0x000c = 12 from the request,<br/>value 0x0053 = 83 from the response"]
    k --> e{"entry for key 12<br/>at device 08?"}
    e -- yes --> v["heatpump.outside_temp = 83 × 0.1 = 8.3 °C"]
    e -- no --> u["heatpump.reg_12 = 83"]
    r -- no --> n["not decoded<br/>(telegram still stored and shown)"]
```

- **Messages** match a command (`pb`, `sb`), optionally source and destination
  and leading data bytes, and read **fields** at byte offsets.
- **Register sets** cover commands that read many values selected by a key
  (e.g. Wolf's `50 22 <crc> <register>`): the key comes from the request, the
  value from the response (or from the request for writes and broadcasts).
- Values belong to a device: the slave for master-slave telegrams, the sender
  for the others, or the message's `device`.
- Registers without an entry get a generic name (`reg_<number>`), so they are
  recorded and can be identified later.

## Writing a message

```toml
[[message]]
name = "datetime"
pb = 0x07
sb = 0x00
category = "outside"
fields = [
  { name = "outside_temp", at = 0, type = "data2b", unit = "°C", text = { en = "Outside temperature", de = "Außentemperatur" } },
  { name = "minute", at = 3, type = "bcd" },
  { name = "hour", at = 4, type = "bcd" },
]
```

`at` counts data bytes after the length byte. For master-slave telegrams,
`part = "response"` on a field reads from the response.

### Data types

| Type | Bytes | Meaning |
|---|---|---|
| `u8`, `i8` | 1 | unsigned / signed byte |
| `u16`, `i16` | 2 | little endian |
| `u16be`, `i16be` | 2 | big endian |
| `u24`, `u32`, `i32` | 3, 4 | little endian |
| `bcd` | 1 | binary coded decimal 0–99, `ff` = invalid |
| `data1b` | 1 | signed, `80` = invalid |
| `data1c` | 1 | unsigned / 2, `ff` = invalid |
| `data2b` | 2 | signed / 256, `8000` = invalid |
| `data2c` | 2 | signed / 16, `8000` = invalid |
| `bit` | 1 | one bit (`bit = 0..7`) |
| `hex` | `len` | bytes as hex text |
| `ascii` | `len` | bytes as text |

Further field options: `factor`, `unit`, `invalid` (raw value meaning "no
value"), `values` (labels for raw values, e.g. `{ 0 = "off", 1 = "on" }`),
`text` (description), `category`.

A `factor` is stored as a fraction (`0.1` as 1/10, `0.003921568627` as
1/255): the raw value is divided exactly, so `235 × 0.1` gives 23.5. A factor
that is no fraction of 32-bit integers within 10⁻⁹ is a load error.

## Writing register entries

In a device file, entries need no address; the installation binds the file to
one:

```toml
[[registers]]
name = "register"
key = "u16"
commands = [
  { pb = 0x50, sb = 0x22, prefix = "xx" },                    # reads
  { pb = 0x50, sb = 0x23, prefix = "xx", part = "request" },  # writes, broadcasts
]
value = { type = "i16", invalid = 0x8000 }
entries = [
  { key = 12, name = "outside_temp", factor = 0.1, unit = "°C", category = "outside" },
  { key = 10010, name = "water_pressure", factor = 0.01, unit = "bar" },
  { key = 0x3079, name = "pump", type = "bit", bit = 0 },
]
```

Register sets with the same command, prefix and key type are merged across
files, so each device file can add its entries.

## Naming conventions

- Names are English, lowercase with underscores: `outside_temp`,
  `compressor_hours`.
- Mark unverified meanings with a comment (`# guess`) and confirmed ones
  (`# display`: seen on the controller's display).
- Texts shown to people can be translated: `text = { en = "...", de = "..." }`.
  Supported languages: `en` (required) and `de`; another language code is a
  load error (add it to `LANGUAGES` in `ebus-decode/src/table.rs`).

## Testing a definition

```sh
openebus-daemon decode "3008502203cc0c00 / 025300"   # one telegram, as the monitor prints it
openebus-daemon check-config                        # all files load, no conflicts
openebus-daemon monitor                             # live, with decoded values
cargo test -p ebus-decode                           # the library's own tests
```

After changing a definition, restart the daemon. With raw telegrams stored in
InfluxDB, `ebus-influx-tools redecode --replace` applies the change to the
history.

## Finding out what an unknown value means

1. Let the daemon record for a while; unknown registers appear as `reg_*`
   in the web UI and InfluxDB.
2. `ebus-influx-tools correlate` compares them with reference measurements
   (your own sensors, a weather station, a power meter) and with all named
   eBUS values, and suggests matches with factor and offset.
3. Compare with the display of the controller: change a setting and watch
   which register changes in the monitor.
4. Add the entry with a `# guess` comment, and remove the comment once
   confirmed.

Contributions of confirmed meanings for any device are welcome.
