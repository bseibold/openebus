# Device definitions

What the telegrams of eBUS devices mean, one file per device type, one folder
per manufacturer. The format is described in `ebus-decode` (crate docs).

- `categories.toml`: display categories used by the files below
- `standard/ebus.toml`: standard messages of the eBUS application layer
  specification, independent of the manufacturer
- `wolf/`: Wolf devices; register reads `50 22 cc <register>`

An installation file binds device types to bus addresses and includes the
general files:

```toml
library = "path/to/definitions"
include = ["categories", "standard/ebus"]

[devices]
08 = { name = "heatpump", type = "wolf/cha" }
51 = { name = "heating_circuit", type = "wolf/mm" }
```

## Wolf

Imported from the parameter data of Wolf's Smartset software (for its ISM7
gateway): register numbers, data types, units and value labels. Names are
derived from the English texts; `text` keeps the English and German
originals. Registers that are not plain 16-bit values (time programs, dates
and times, texts, solar statistics) are not imported yet; each file lists what
it leaves out.

### Telegrams

- read: `50 22 <crc> <register lo hi>` to the slave address; the response
  holds the value (16 bit, low byte first)
- write: `50 23 <crc> <register lo hi> <value lo hi>` to the master address
  of the device (slave address - 5); no response data
- broadcast: the same as write, to `fe`; the controller distributes values
  this way (e.g. its status bits in register 10830, every 8 minutes)

`<crc>`: CRC-8 with polynomial 0x5c, start value 0, over the following data
bytes, except that the last byte is XORed in without the shift steps:

```
crc = 0
for each data byte b except the last:
    crc = crc ^ b
    repeat 8 times: crc = (crc << 1) ^ 0x5c if crc & 0x80 else crc << 1   (8 bit)
crc = crc ^ last byte
```

For register reads this was found by an ioBroker forum user
(https://forum.iobroker.net/post/1356844); for writes it was confirmed with
all 30 different 50 23 telegrams recorded on a Wolf bus. The BM-2 controller
always sends `cc` in reads (the CRC of register 14), and the devices answer
anyway; reads with the correct CRC work as well.

The BM-2 keeps its clock in registers 10161 (time: low byte minutes, high
byte hours) and 10160 (date: bits 0-4 day - 1, bits 5-8 month - 1, bits 9-15
year - 2000). Writing 10161 with `50 23` to its master address 30 is
acknowledged but does not change the clock; the same write to its slave
address 35 gets no answer, and the form `00 <register> <value> 9d 01 00 00`
is not acknowledged.

Entries are unverified unless a comment says otherwise. `wolf/cha.toml` and
`wolf/mm.toml` start with entries confirmed on a real installation (CHA heat
pump with BM-2 controller and MM mixer module); `wolf/bm-2.toml` and
`wolf/mm.toml` end with messages observed on that bus.

| File | Device |
|---|---|
| `cha.toml`, `fha.toml` | air/water monoblock heat pumps |
| `bwl-1.toml`, `bwl-1s.toml`, `bws-1.toml`, `bww-1.toml` | heat pumps (air/water, split, brine/water, water/water) |
| `cgb.toml`, `cgb-2*.toml`, `cgg-2.toml`, `cgg-3.toml`, `cgu-2.toml`, `fgb.toml`, `mgk-2.toml`, `tgb-2.toml` | gas boilers |
| `cob.toml`, `cob-2.toml`, `tob.toml` | oil boilers |
| `dfb.toml` | heat generator |
| `bm-2.toml`, `bm.toml` | control modules; `dhk-*`, `mk-*`, `ww-*`, `wwsystem-*`, `zirksol-*`: their direct heating circuit, mixer circuit, hot water, circulation/solar parts |
| `rm-2.toml` | room module (with `dhk-rm-2`, `wwsystem-rm-2`) |
| `mm.toml`, `km.toml`, `sm1.toml`, `sm2.toml` | mixer, cascade and solar modules |
| `r1-2.toml`, `r21.toml`, `r3.toml` | older controllers |

## Acknowledgements

The Wolf data comes from the ism7mqtt project by zivillian
(https://github.com/zivillian/ism7mqtt, GPL-3.0), an unofficial MQTT client
for Wolf's ISM7 gateway that publishes Wolf's parameter, converter, device
and text tables (`src/ism7mqtt/Resources/`). It is not an official Wolf
source.
