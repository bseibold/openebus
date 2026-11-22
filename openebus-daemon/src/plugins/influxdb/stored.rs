//! Reading the undecoded telegrams back from InfluxDB, to decode them again.

use std::collections::VecDeque;
use std::time::{Duration, UNIX_EPOCH};

use anyhow::{Context, Result};
use openebus::{Adapter, BoxFuture, Error, Event, Telegram};

use super::sink::RAW_MEASUREMENT;
use super::write::{Endpoint, Target};
use crate::util::hex_bytes;

fn byte(s: &str) -> Option<u8> {
    u8::from_str_radix(s, 16).ok()
}

/// Converts the rows of a query result (`series[0]`) into telegrams.
fn telegrams(result: &serde_json::Value) -> Result<Vec<Telegram>> {
    let Some(series) = result["series"].get(0) else {
        return Ok(Vec::new());
    };
    let columns: Vec<&str> = series["columns"]
        .as_array()
        .context("no columns")?
        .iter()
        .filter_map(|c| c.as_str())
        .collect();
    let col = |name: &str| {
        columns
            .iter()
            .position(|c| *c == name)
            .with_context(|| format!("no column {name}"))
    };
    let (time, data, response) = (col("time")?, col("data")?, col("response")?);
    let (src, dst, pb, sb) = (col("src")?, col("dst")?, col("pb")?, col("sb")?);
    // only in data written since unanswered telegrams are recorded
    let unanswered = col("unanswered").ok();
    let rejected = col("rejected").ok();
    let mut out = Vec::new();
    for row in series["values"].as_array().context("no values")? {
        let s = |i: usize| row[i].as_str();
        let parsed = (|| {
            Some(Telegram {
                time: UNIX_EPOCH + Duration::from_millis(row[time].as_u64()?),
                src: byte(s(src)?)?,
                dst: byte(s(dst)?)?,
                pb: byte(s(pb)?)?,
                sb: byte(s(sb)?)?,
                data: hex_bytes(s(data)?)?,
                response: match s(response) {
                    Some(r) => Some(hex_bytes(r)?),
                    None => None,
                },
                unanswered: unanswered.is_some_and(|i| row[i].as_i64() == Some(1)),
                rejected: rejected.is_some_and(|i| row[i].as_i64() == Some(1)),
            })
        })();
        match parsed {
            Some(t) => out.push(t),
            None => log::warn!("skipping unreadable row {row}"),
        }
    }
    Ok(out)
}

/// The stored telegrams of a time range, oldest first, as an [`Adapter`].
pub struct RawHistory {
    endpoint: Endpoint,
    from: i64,
    to: i64,
    chunk: i64,
    queue: VecDeque<Telegram>,
}

impl RawHistory {
    /// Telegrams with `from <= time < to` (milliseconds).
    pub fn new(endpoint: Endpoint, from: i64, to: i64) -> Self {
        Self {
            endpoint,
            from,
            to,
            chunk: 3_600_000,
            queue: VecDeque::new(),
        }
    }

    /// Time of the oldest stored telegram.
    pub async fn first_time(endpoint: &Endpoint) -> Result<Option<i64>> {
        let db = endpoint.database(Target::Raw);
        let r = endpoint
            .query(
                Some(db),
                &format!("SELECT first(data) FROM {RAW_MEASUREMENT}"),
            )
            .await?;
        Ok(r["series"][0]["values"][0][0].as_i64())
    }

    async fn fetch(&mut self) -> Result<()> {
        let end = (self.from + self.chunk).min(self.to);
        let q = format!(
            "SELECT time, data, response, src, dst, pb, sb FROM {RAW_MEASUREMENT} \
             WHERE time >= {}ms AND time < {end}ms",
            self.from
        );
        let db = self.endpoint.database(Target::Raw).to_string();
        let result = self.endpoint.query(Some(&db), &q).await?;
        self.queue.extend(telegrams(&result)?);
        self.from = end;
        Ok(())
    }
}

impl Adapter for RawHistory {
    fn describe(&self) -> String {
        "stored raw telegrams".into()
    }

    fn next_event(&mut self) -> BoxFuture<'_, Result<Event, Error>> {
        Box::pin(async move {
            loop {
                if let Some(t) = self.queue.pop_front() {
                    return Ok(Event::Telegram(t));
                }
                if self.from >= self.to {
                    return Err(Error::Closed);
                }
                self.fetch()
                    .await
                    .map_err(|e| Error::Other(format!("{e:#}")))?;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows() {
        let result: serde_json::Value = serde_json::from_str(
            r#"{"statement_id":0,"series":[{"name":"telegram",
            "columns":["time","data","response","src","dst","pb","sb"],
            "values":[[1000,"cc0c00","5300","30","08","50","22"],
                      [2000,"0080","","30","fe","07","00"],
                      [3000,"zz",null,"30","fe","07","00"],
                      [4000,"01",null,"30","fe","07","00"]]}]}"#,
        )
        .unwrap();
        let t = telegrams(&result).unwrap();
        assert_eq!(t.len(), 3);
        assert_eq!(t[0].to_string(), "3008502203cc0c00 / 025300");
        assert_eq!(t[0].time, UNIX_EPOCH + Duration::from_secs(1));
        assert_eq!(t[1].response, Some(vec![]));
        assert_eq!(t[2].to_string(), "30fe07000101");
        assert!(
            telegrams(&serde_json::json!({"statement_id": 0}))
                .unwrap()
                .is_empty()
        );
    }
}
