//! Turns telegrams and their decoding into InfluxDB points.

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use ebus_decode::{Decoded, Value};
use openebus::Telegram;

use super::write::{FieldValue, Point, Target};
use crate::util::hex;

/// Measurement of the undecoded telegrams.
pub const RAW_MEASUREMENT: &str = "telegram";

/// The undecoded telegram as a point.
pub fn raw_point(t: &Telegram) -> Point {
    let mut fields = vec![("data".to_string(), FieldValue::Text(hex(&t.data)))];
    if let Some(r) = &t.response {
        fields.push(("response".to_string(), FieldValue::Text(hex(r))));
    }
    if t.unanswered {
        fields.push(("unanswered".to_string(), FieldValue::Int(1)));
    }
    if t.rejected {
        fields.push(("rejected".to_string(), FieldValue::Int(1)));
    }
    Point {
        measurement: RAW_MEASUREMENT.into(),
        tags: vec![
            ("src".into(), format!("{:02x}", t.src)),
            ("dst".into(), format!("{:02x}", t.dst)),
            ("pb".into(), format!("{:02x}", t.pb)),
            ("sb".into(), format!("{:02x}", t.sb)),
        ],
        fields,
        time: t.time,
    }
}

/// Decides which values to write: a value is written when it changed, or
/// when it was last written `interval` ago. One measurement per device.
pub struct Sink {
    raw: bool,
    interval: Duration,
    last: HashMap<(String, String), (Value, SystemTime)>,
}

impl Sink {
    pub fn new(raw: bool, interval: Duration) -> Self {
        Self {
            raw,
            interval,
            last: HashMap::new(),
        }
    }

    /// The points for one telegram.
    pub fn points(&mut self, t: &Telegram, decoded: Option<&Decoded>) -> Vec<(Target, Point)> {
        let mut points = Vec::new();
        if self.raw {
            points.push((Target::Raw, raw_point(t)));
        }
        let Some(decoded) = decoded else {
            return points;
        };
        let mut fields = Vec::new();
        for reading in &decoded.readings {
            let key = (decoded.device.clone(), reading.name.clone());
            let due = match self.last.get(&key) {
                Some((value, at)) => {
                    *value != reading.value
                        || t.time.duration_since(*at).unwrap_or_default() >= self.interval
                        // time went backwards (clock change, replay of unsorted files)
                        || t.time < *at
                }
                None => true,
            };
            if due {
                let value = match &reading.value {
                    Value::Number(n) => FieldValue::Float(*n),
                    Value::Text(s) => FieldValue::Text(s.clone()),
                };
                fields.push((reading.name.clone(), value));
                self.last.insert(key, (reading.value.clone(), t.time));
            }
        }
        if !fields.is_empty() {
            points.push((
                Target::Main,
                Point {
                    measurement: decoded.device.clone(),
                    tags: Vec::new(),
                    fields,
                    time: t.time,
                },
            ));
        }
        points
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ebus_decode::{Definitions, Frame};
    use std::time::UNIX_EPOCH;

    const DEFS: &str = r#"
[devices]
08 = "heatpump"

[[registers]]
name = "params"
pb = 0x50
sb = 0x22
prefix = "cc"
key = "u16"
value = { type = "i16", invalid = 0x8000 }
entries = [{ key = 0x000c, name = "outside_temp", factor = 0.1 }]
"#;

    fn telegram(secs: u64, value: u8) -> Telegram {
        Telegram {
            time: UNIX_EPOCH + Duration::from_secs(secs),
            src: 0x30,
            dst: 0x08,
            pb: 0x50,
            sb: 0x22,
            data: vec![0xcc, 0x0c, 0x00],
            response: Some(vec![value, 0x00]),
            unanswered: false,
            rejected: false,
        }
    }

    fn lines(sink: &mut Sink, defs: &Definitions, t: &Telegram) -> Vec<(Target, String)> {
        let frame = Frame {
            src: t.src,
            dst: t.dst,
            pb: t.pb,
            sb: t.sb,
            data: &t.data,
            response: t.response.as_deref(),
        };
        sink.points(t, defs.decode(&frame).as_ref())
            .into_iter()
            .map(|(t, p)| (t, p.to_line().unwrap()))
            .collect()
    }

    #[test]
    fn writes_changes_and_heartbeats() {
        let defs = Definitions::from_toml(DEFS).unwrap();
        let mut s = Sink::new(false, Duration::from_secs(300));
        assert_eq!(
            lines(&mut s, &defs, &telegram(0, 83)),
            [(Target::Main, "heatpump outside_temp=8.3 0".to_string())]
        );
        assert!(lines(&mut s, &defs, &telegram(20, 83)).is_empty()); // unchanged
        assert_eq!(
            lines(&mut s, &defs, &telegram(40, 84)),
            [(Target::Main, "heatpump outside_temp=8.4 40000".to_string())]
        );
        assert!(lines(&mut s, &defs, &telegram(339, 84)).is_empty());
        assert_eq!(lines(&mut s, &defs, &telegram(340, 84)).len(), 1); // heartbeat
    }

    #[test]
    fn raw_telegrams() {
        let defs = Definitions::from_toml(DEFS).unwrap();
        let mut s = Sink::new(true, Duration::from_secs(300));
        let points = lines(&mut s, &defs, &telegram(1, 83));
        assert_eq!(
            points[0],
            (
                Target::Raw,
                r#"telegram,src=30,dst=08,pb=50,sb=22 data="cc0c00",response="5300" 1000"#
                    .to_string()
            )
        );
        assert_eq!(points.len(), 2);
    }
}
