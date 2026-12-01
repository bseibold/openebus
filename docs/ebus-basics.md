# eBUS basics

A short introduction to the eBUS for readers new to it: enough to understand
what the adapter does and what the telegrams in the monitor mean. Section
numbers (§) refer to the eBUS specification "Physikalische Schicht – OSI 1,
Verbindungsschicht – OSI 2", V1.3.1, which the code follows.

## What the eBUS is

The eBUS ("energy bus") is a two-wire bus used by many heating systems:
boilers, heat pumps, controllers, room units, mixer and solar modules talk to
each other over it. It is common in heating systems from several European
manufacturers.

- **Physical layer:** two wires, polarity independent at most devices. The
  bus is powered by a current source in one device (or a separate supply).
  A logical 1 is about 15–24 V, a logical 0 about 9–12 V. Devices send a 0 by
  drawing current so the voltage drops.
- **Bit rate:** 2400 Bd, one byte is a start bit, 8 data bits (least
  significant first) and a stop bit: about 4.2 ms per byte.
- **Shared medium:** every device sees every byte, including its own.
  A sender reads back the echo of each byte to detect collisions.

## Masters, slaves and addresses

- **Masters** start communication. There are 25 master addresses
  (`00`, `10`, `30`, `70`, `f0`, `01`, `11`, … `ff`); the lower nibble is the
  priority class, the upper nibble the sub-address. Lower addresses win
  arbitration.
- **Slaves** only answer. Every master address `M` has an associated slave
  address `M + 5` (e.g. master `30`, slave `35`). There are also slave-only
  addresses.
- **Broadcast** address `fe`: to all devices, without answer.

The openebus adapter uses master address `ff` by default: the lowest
priority, so it never gets in the way of the heating system's own devices.

## SYN and bus access

The bus is idle when a **`SYN`** symbol (`aa`) is on it. One device on the
bus (often the controller or the heat source) sends a `SYN` whenever the bus
has been quiet for a while (the "AUTO-SYN generator"; on an idle bus a `SYN`
arrives every few tens of milliseconds).

A master that wants to send waits for a `SYN` and then sends its own address.
If several start at the same time, the bus acts as a wired AND: a 0 bit wins
over a 1 bit. Each master compares the echo with what it sent; the one whose
address comes back unchanged has won (**arbitration**). The others wait.

The address has to start at a precise time after the `SYN` (4300–4360 µs
after its start edge), which is why the adapter does arbitration in an
interrupt.

After a successful access, a master has to wait a few `SYN`s before trying
again (**lockout counter**, 3 by default), so other masters get their turn.

## Telegram types

```mermaid
flowchart TB
    subgraph ms["Master-slave telegram"]
        direction LR
        a1["Command<br/>QQ ZZ PB SB NN data CRC"] --> a2["ACK<br/>(slave)"] --> a3["Response<br/>NN data CRC"] --> a4["ACK<br/>(master)"] --> a5["SYN<br/>(master)"]
    end
    subgraph mm["Master-master telegram"]
        direction LR
        b1["Command<br/>QQ ZZ PB SB NN data CRC"] --> b2["ACK<br/>(receiving master)"] --> b3["SYN"]
    end
    subgraph bc["Broadcast"]
        direction LR
        c1["Command<br/>QQ fe PB SB NN data CRC"] --> c3["SYN"]
    end
```

| Field | Meaning |
|---|---|
| `QQ` | source: master address of the sender |
| `ZZ` | destination: a slave, a master, or `fe` (broadcast) |
| `PB SB` | primary and secondary command, e.g. `07 04` = identification |
| `NN` | number of data bytes (0–16) |
| data | the payload |
| CRC | CRC-8 (polynomial 0x9b) over the preceding bytes |
| ACK / NAK | `00` = received correctly, `ff` = CRC error |

- **ACK/NAK and repeat:** if the receiver answers NAK, the sender repeats the
  command once. If it is NAKed again, the telegram failed.
- **Escaping:** `aa` (`SYN`) and `a9` (escape) inside a telegram are sent as
  `a9 01` and `a9 00`, so a `SYN` always means "bus free".

### Example

The heating controller (master `30`) asks the heat pump (slave `08`) for a
register value with the Wolf-specific command `50 22`:

```text
30 08 50 22 03 cc 0c 00 [crc]   command: 3 data bytes (cc = checksum, 000c = register 12)
00                               ACK from the heat pump
02 53 00 [crc]                   response: 2 data bytes, value 0x0053 = 83
00                               ACK from the controller
aa                               SYN: bus free
```

In the monitor and the API, this appears as one telegram:

```json
{"type":"telegram","src":"30","dst":"08","pb":"50","sb":"22","data":"cc0c00","response":"5300"}
```

## Special cases the adapter reports

| Case | Shown as |
|---|---|
| nobody acknowledged the command (destination absent) | telegram with `unanswered: true` |
| the receiver rejected the command (NAK) and no repeat succeeded | telegram with `rejected: true` |
| bytes between two `SYN`s that form no valid telegram (collision, noise, truncated) | `bus_error` with the raw bytes |

## Standard and manufacturer commands

The eBUS application layer specification defines standard commands, for
example:

| PB SB | Meaning |
|---|---|
| `07 00` | date and time broadcast |
| `07 04` | identification (manufacturer, device ID, software and hardware version) |
| `07 fe` | inquiry of existence |
| `05 03`, `05 07` | burner and operating data |

Most of the useful data, however, is in manufacturer-specific commands (for
Wolf devices mostly `50 22` register reads and `50 23` writes). What they mean
is described in the device definitions: see [FORMAT.md](../definitions/FORMAT.md).
