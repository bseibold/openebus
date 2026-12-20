//! The MQTT packets a client wrote (`MemNet::written`), decoded for the
//! tests. (`openebus_mqtt::packet` decodes what a broker sends, not what a
//! client sends.)

use alloc::string::String;
use alloc::vec::Vec;

/// A packet of the client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Packet {
    Connect {
        client_id: String,
        keep_alive: u16,
        username: Option<String>,
        password: Option<String>,
        /// Topic, payload, QoS, retain.
        will: Option<(String, String, u8, bool)>,
    },
    Publish {
        topic: String,
        payload: String,
        qos: u8,
        retain: bool,
    },
    PingReq,
    Disconnect,
}

fn string(b: &[u8], at: &mut usize) -> String {
    let len = usize::from(u16::from_be_bytes([b[*at], b[*at + 1]]));
    let s = String::from_utf8_lossy(&b[*at + 2..*at + 2 + len]).into_owned();
    *at += 2 + len;
    s
}

/// The first packet in `buf` and its length; `None` if it is not complete.
pub fn decode(buf: &[u8]) -> Option<(Packet, usize)> {
    let first = *buf.first()?;
    let (mut len, mut n, mut shift) = (0usize, 1usize, 0);
    loop {
        let b = *buf.get(n)?;
        len |= usize::from(b & 0x7f) << shift;
        n += 1;
        shift += 7;
        if b & 0x80 == 0 {
            break;
        }
    }
    let body = buf.get(n..n + len)?;
    let packet = match first >> 4 {
        1 => {
            let mut at = 0;
            assert_eq!(string(body, &mut at), "MQTT");
            assert_eq!(body[at], 4, "MQTT 3.1.1");
            let flags = body[at + 1];
            let keep_alive = u16::from_be_bytes([body[at + 2], body[at + 3]]);
            at += 4;
            let client_id = string(body, &mut at);
            let will = (flags & 0x04 != 0).then(|| {
                let topic = string(body, &mut at);
                let payload = string(body, &mut at);
                (topic, payload, (flags >> 3) & 3, flags & 0x20 != 0)
            });
            let username = (flags & 0x80 != 0).then(|| string(body, &mut at));
            let password = (flags & 0x40 != 0).then(|| string(body, &mut at));
            Packet::Connect {
                client_id,
                keep_alive,
                username,
                password,
                will,
            }
        }
        3 => {
            let mut at = 0;
            let qos = (first >> 1) & 3;
            let topic = string(body, &mut at);
            if qos > 0 {
                at += 2;
            }
            Packet::Publish {
                topic,
                payload: String::from_utf8_lossy(&body[at..]).into_owned(),
                qos,
                retain: first & 1 != 0,
            }
        }
        12 => Packet::PingReq,
        14 => Packet::Disconnect,
        t => panic!("unexpected packet type {t}"),
    };
    Some((packet, n + len))
}

/// All the packets in `bytes`.
pub fn decode_all(mut bytes: &[u8]) -> Vec<Packet> {
    let mut packets = Vec::new();
    while let Some((p, n)) = decode(bytes) {
        packets.push(p);
        bytes = &bytes[n..];
    }
    packets
}

/// The packets the client wrote on connection `index` of `net`.
pub fn packets(net: &crate::hal::mem::MemNet, index: usize) -> Vec<Packet> {
    decode_all(&net.written(index))
}

/// The `(topic, payload)` of the publishes among `packets`.
pub fn publishes(packets: &[Packet]) -> Vec<(&str, &str)> {
    packets
        .iter()
        .filter_map(|p| match p {
            Packet::Publish { topic, payload, .. } => Some((topic.as_str(), payload.as_str())),
            _ => None,
        })
        .collect()
}

/// The last payload published to `topic` in `packets`.
pub fn payload<'a>(packets: &'a [Packet], topic: &str) -> Option<&'a str> {
    publishes(packets)
        .into_iter()
        .rev()
        .find(|(t, _)| *t == topic)
        .map(|(_, p)| p)
}
