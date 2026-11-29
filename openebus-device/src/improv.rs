//! Improv Wi-Fi over the serial port (<https://www.improv-wifi.com/serial/>),
//! as the web flasher (ESP Web Tools) uses it after an install: it asks for
//! the device's state and info, can list the networks the device sees, and
//! sends the WiFi network to join; the device answers with its address.
//!
//! The packets share the USB serial port with the console and the log:
//! [`Demux`] takes the console's input bytes and separates Improv packets
//! (`IMPROV`, version 1, type, length, data, checksum, at the start of a
//! line) from what the console should see. Answers are written as whole
//! packets between newlines, so the browser finds them at the start of a
//! line even between log lines.

use alloc::string::String;
use alloc::vec::Vec;

const HEADER: &[u8; 6] = b"IMPROV";
const VERSION: u8 = 1;

/// Packet types.
pub const TYPE_CURRENT_STATE: u8 = 0x01;
pub const TYPE_ERROR_STATE: u8 = 0x02;
pub const TYPE_RPC: u8 = 0x03;
pub const TYPE_RPC_RESULT: u8 = 0x04;

/// RPC commands.
pub const CMD_WIFI_SETTINGS: u8 = 0x01;
pub const CMD_CURRENT_STATE: u8 = 0x02;
pub const CMD_INFO: u8 = 0x03;
pub const CMD_WIFI_NETWORKS: u8 = 0x04;

/// Device states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    /// Waiting for a WiFi network.
    Ready = 0x02,
    /// Trying to join the network it was sent.
    Provisioning = 0x03,
    /// On the network (the RPC result carries the address).
    Provisioned = 0x04,
}

/// Error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Error {
    None = 0x00,
    InvalidRpc = 0x01,
    UnknownCommand = 0x02,
    UnableToConnect = 0x03,
    Unknown = 0xff,
}

/// A command from the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rpc {
    WifiSettings {
        ssid: String,
        password: String,
    },
    CurrentState,
    Info,
    WifiNetworks,
    /// A command this firmware does not implement (answered with
    /// [`Error::UnknownCommand`]).
    Other(u8),
    /// A packet that does not parse (answered with [`Error::InvalidRpc`]).
    Invalid,
}

impl Rpc {
    fn decode(packet_type: u8, data: &[u8]) -> Self {
        if packet_type != TYPE_RPC {
            return Self::Invalid;
        }
        let (Some(&command), Some(&len)) = (data.first(), data.get(1)) else {
            return Self::Invalid;
        };
        let Some(args) = data.get(2..2 + len as usize) else {
            return Self::Invalid;
        };
        match command {
            CMD_WIFI_SETTINGS => {
                let mut fields = Fields(args);
                match (fields.next(), fields.next()) {
                    (Some(ssid), Some(password)) => {
                        match (core::str::from_utf8(ssid), core::str::from_utf8(password)) {
                            (Ok(ssid), Ok(password)) => Self::WifiSettings {
                                ssid: String::from(ssid),
                                password: String::from(password),
                            },
                            _ => Self::Invalid,
                        }
                    }
                    _ => Self::Invalid,
                }
            }
            CMD_CURRENT_STATE => Self::CurrentState,
            CMD_INFO => Self::Info,
            CMD_WIFI_NETWORKS => Self::WifiNetworks,
            other => Self::Other(other),
        }
    }
}

/// Length-prefixed fields.
struct Fields<'a>(&'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<&'a [u8]> {
        let (&len, rest) = self.0.split_first()?;
        let field = rest.get(..len as usize)?;
        self.0 = &rest[len as usize..];
        Some(field)
    }
}

/// What [`Demux::push`] made of a byte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Push {
    /// Held back: maybe the start of a packet.
    Held,
    /// Not Improv: these bytes go to the console (the byte, or bytes held
    /// back before it).
    Console(Vec<u8>),
    /// A complete packet.
    Rpc(Rpc),
}

/// Separates Improv packets from console input.
#[derive(Debug, Default)]
pub struct Demux {
    buf: Vec<u8>,
    /// At the start of a line (only there a packet may begin).
    line_start: bool,
    /// A packet just ended: its newline is not console input.
    after_packet: bool,
}

impl Demux {
    pub fn new() -> Self {
        Self {
            buf: Vec::new(),
            line_start: true,
            after_packet: false,
        }
    }

    pub fn push(&mut self, byte: u8) -> Push {
        if core::mem::take(&mut self.after_packet) && byte == b'\n' {
            return Push::Held;
        }
        if self.buf.is_empty() {
            if self.line_start && byte == HEADER[0] {
                self.buf.push(byte);
                return Push::Held;
            }
            self.line_start = matches!(byte, b'\n' | b'\r');
            return Push::Console(alloc::vec![byte]);
        }
        self.buf.push(byte);
        let n = self.buf.len();
        if n <= HEADER.len() {
            if byte == HEADER[n - 1] {
                return Push::Held;
            }
            // not a packet after all: the console gets what was held
            let bytes = core::mem::take(&mut self.buf);
            self.line_start = matches!(byte, b'\n' | b'\r');
            return Push::Console(bytes);
        }
        // header, version, type, length, data, checksum
        if n < 9 {
            return Push::Held;
        }
        let total = 9 + self.buf[8] as usize + 1;
        if n < total {
            return Push::Held;
        }
        let packet = core::mem::take(&mut self.buf);
        // the browser ends every packet with a newline
        self.line_start = true;
        self.after_packet = true;
        let sum = packet[..total - 1]
            .iter()
            .fold(0u8, |s, b| s.wrapping_add(*b));
        if packet[6] != VERSION || sum != packet[total - 1] {
            return Push::Rpc(Rpc::Invalid);
        }
        Push::Rpc(Rpc::decode(packet[7], &packet[9..total - 1]))
    }
}

/// A packet to the browser, framed by newlines.
fn packet(packet_type: u8, data: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(data.len() + 12);
    p.push(b'\n');
    p.extend_from_slice(HEADER);
    p.push(VERSION);
    p.push(packet_type);
    p.push(data.len() as u8);
    p.extend_from_slice(data);
    let sum = p[1..].iter().fold(0u8, |s, b| s.wrapping_add(*b));
    p.push(sum);
    p.push(b'\n');
    p
}

pub fn current_state(state: State) -> Vec<u8> {
    packet(TYPE_CURRENT_STATE, &[state as u8])
}

pub fn error_state(error: Error) -> Vec<u8> {
    packet(TYPE_ERROR_STATE, &[error as u8])
}

/// The result of `command`: strings, each length-prefixed (cut to fit the
/// packet's 255 bytes). No strings: the end of a list (networks).
pub fn rpc_result(command: u8, strings: &[&str]) -> Vec<u8> {
    // data: command, length, fields: at most 255 bytes, so fields <= 253
    let mut fields = Vec::new();
    for s in strings {
        if fields.len() >= 253 {
            break;
        }
        let room = 253 - fields.len() - 1;
        let mut end = s.len().min(room);
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        fields.push(end as u8);
        fields.extend_from_slice(&s.as_bytes()[..end]);
    }
    let mut data = alloc::vec![command, fields.len() as u8];
    data.extend_from_slice(&fields);
    packet(TYPE_RPC_RESULT, &data)
}

/// The chip family name the browser expects (`ESP32-C3`, ...), by ESP chip id.
pub fn chip_family(chip_id: u16) -> &'static str {
    match chip_id {
        5 => "ESP32-C3",
        13 => "ESP32-C6",
        23 => "ESP32-C5",
        _ => "ESP32",
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::ToString;
    use std::vec;

    /// A packet as the browser writes it (serial-sdk `writePacketToStream`).
    fn from_browser(packet_type: u8, data: &[u8]) -> Vec<u8> {
        let mut p = b"IMPROV".to_vec();
        p.push(1);
        p.push(packet_type);
        p.push(data.len() as u8);
        p.extend_from_slice(data);
        p.push(p.iter().fold(0u8, |s, b| s.wrapping_add(*b)));
        p.push(b'\n');
        p
    }

    fn rpc(command: u8, args: &[u8]) -> Vec<u8> {
        let mut data = vec![command, args.len() as u8];
        data.extend_from_slice(args);
        from_browser(TYPE_RPC, &data)
    }

    /// Feeds bytes; returns the console's bytes and the packets.
    fn feed(demux: &mut Demux, bytes: &[u8]) -> (Vec<u8>, Vec<Rpc>) {
        let (mut console, mut rpcs) = (Vec::new(), Vec::new());
        for &b in bytes {
            match demux.push(b) {
                Push::Held => {}
                Push::Console(c) => console.extend(c),
                Push::Rpc(r) => rpcs.push(r),
            }
        }
        (console, rpcs)
    }

    /// Decodes a packet to the browser as serial-sdk `_handleIncomingPacket`
    /// does: (type, data), or None if the browser would reject it.
    fn as_browser_sees(bytes: &[u8]) -> Option<(u8, Vec<u8>)> {
        // the browser finds it at a line start
        let start = bytes.iter().position(|&b| b == b'I')?;
        assert_eq!(bytes[start - 1], b'\n');
        let line = &bytes[start..];
        assert_eq!(&line[..6], b"IMPROV");
        let len = line[8] as usize;
        let packet = &line[..9 + len + 1];
        let sum = packet[..packet.len() - 1]
            .iter()
            .fold(0u8, |s, b| s.wrapping_add(*b));
        (line[6] == 1 && sum == packet[packet.len() - 1])
            .then(|| (line[7], packet[9..9 + len].to_vec()))
    }

    fn result_strings(data: &[u8]) -> Vec<std::string::String> {
        let total = data[1] as usize;
        let mut out = Vec::new();
        let mut i = 2;
        while i < 2 + total {
            let n = data[i] as usize;
            out.push(
                std::str::from_utf8(&data[i + 1..i + 1 + n])
                    .unwrap()
                    .to_string(),
            );
            i += n + 1;
        }
        out
    }

    #[test]
    fn packets_between_console_input() {
        let mut d = Demux::new();
        let mut input = b"status\r".to_vec();
        input.extend(rpc(CMD_CURRENT_STATE, &[]));
        let mut args = vec![5];
        args.extend(b"MyNet");
        args.push(8);
        args.extend(b"pass word");
        args.truncate(1 + 5 + 1 + 8); // "pass wor"
        input.extend(rpc(CMD_WIFI_SETTINGS, &args));
        input.extend(b"help\r");
        let (console, rpcs) = feed(&mut d, &input);
        assert_eq!(console, b"status\rhelp\r");
        assert_eq!(
            rpcs,
            [
                Rpc::CurrentState,
                Rpc::WifiSettings {
                    ssid: "MyNet".into(),
                    password: "pass wor".into()
                }
            ]
        );
    }

    #[test]
    fn typed_i_and_lookalikes_reach_the_console() {
        let mut d = Demux::new();
        // "IMP" then something else: released in order
        let (console, rpcs) = feed(&mut d, b"IMPx\rinfo IMPROV\r");
        assert_eq!(console, b"IMPx\rinfo IMPROV\r");
        assert!(rpcs.is_empty());
    }

    #[test]
    fn bad_checksum_version_and_unknown_commands() {
        let mut d = Demux::new();
        let mut p = rpc(CMD_INFO, &[]);
        let n = p.len();
        p[n - 2] ^= 1; // checksum
        assert_eq!(feed(&mut d, &p).1, [Rpc::Invalid]);
        let mut p = rpc(CMD_INFO, &[]);
        p[6] = 2; // version (checksum now wrong too)
        assert_eq!(feed(&mut d, &p).1, [Rpc::Invalid]);
        assert_eq!(feed(&mut d, &rpc(0x07, &[])).1, [Rpc::Other(7)]);
        assert_eq!(
            feed(&mut d, &rpc(CMD_WIFI_SETTINGS, &[9, b'x'])).1,
            [Rpc::Invalid]
        );
        assert_eq!(
            feed(&mut d, &rpc(CMD_WIFI_NETWORKS, &[])).1,
            [Rpc::WifiNetworks]
        );
    }

    #[test]
    fn answers_as_the_browser_reads_them() {
        let (t, data) = as_browser_sees(&current_state(State::Provisioned)).unwrap();
        assert_eq!((t, data), (TYPE_CURRENT_STATE, vec![4]));
        let (t, data) = as_browser_sees(&error_state(Error::UnableToConnect)).unwrap();
        assert_eq!((t, data), (TYPE_ERROR_STATE, vec![3]));
        let r = rpc_result(CMD_INFO, &["openebus", "0.2.0", "ESP32-C3", "Shield v5"]);
        let (t, data) = as_browser_sees(&r).unwrap();
        assert_eq!(t, TYPE_RPC_RESULT);
        assert_eq!(data[0], CMD_INFO);
        assert_eq!(
            result_strings(&data),
            ["openebus", "0.2.0", "ESP32-C3", "Shield v5"]
        );
        // end of a list: no strings
        let (_, data) = as_browser_sees(&rpc_result(CMD_WIFI_NETWORKS, &[])).unwrap();
        assert_eq!(data, [CMD_WIFI_NETWORKS, 0]);
    }

    #[test]
    fn long_results_are_cut_to_fit() {
        let long = "ä".repeat(200);
        let r = rpc_result(CMD_INFO, &[&long, &long]);
        let (_, data) = as_browser_sees(&r).unwrap();
        assert!(data.len() <= 255);
        let strings = result_strings(&data);
        assert!(strings[0].chars().all(|c| c == 'ä'));
        assert_eq!(chip_family(5), "ESP32-C3");
    }
}
