//! The `influxdb` plugin: writes the decoded values to InfluxDB 1.x (one
//! measurement per device, a value when it changed or every `interval`
//! seconds), optionally every telegram undecoded, and adapter statistics.
//!
//! ```toml
//! [[plugin]]
//! name = "influxdb"
//! [plugin.config]
//! url = "http://localhost:8086"
//! database = "ebus"
//! raw = true
//! ```

pub mod correlate;
pub mod sink;
pub mod stored;
pub mod write;

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context as _, Result};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use tokio::task::JoinHandle;

use crate::plugin::{Context, Event, Plugin};
use crate::web::state::State;
use sink::Sink;
use write::{FieldValue, Full, Point, Target, Writer};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InfluxConfig {
    /// Base URL, e.g. `http://localhost:8086`.
    pub url: String,
    pub database: String,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Environment variable holding the password (instead of `password`).
    pub password_env: Option<String>,
    /// Also store every telegram undecoded.
    #[serde(default)]
    pub raw: bool,
    /// Database for the undecoded telegrams; default: `database`.
    pub raw_database: Option<String>,
    /// Retention policy for the undecoded telegrams; default: the database's.
    pub raw_retention_policy: Option<String>,
    /// Points kept in memory while InfluxDB is unreachable.
    #[serde(default = "default_buffer")]
    pub buffer: usize,
    /// Seconds after which an unchanged value is written again. Changed
    /// values are always written.
    #[serde(default = "default_interval")]
    pub interval: u64,
    /// Seconds between adapter statistics points (0 = off).
    #[serde(default = "default_stats_interval")]
    pub stats_interval: u64,
}

fn default_buffer() -> usize {
    1_000_000
}

fn default_interval() -> u64 {
    300
}

fn default_stats_interval() -> u64 {
    60
}

impl InfluxConfig {
    /// The password, from `password` or `password_env`.
    pub fn password(&self) -> Result<Option<String>> {
        match (&self.password, &self.password_env) {
            (Some(p), _) => Ok(Some(p.clone())),
            (None, Some(var)) => std::env::var(var)
                .map(Some)
                .with_context(|| format!("environment variable {var}")),
            (None, None) => Ok(None),
        }
    }

    pub fn interval(&self) -> Duration {
        Duration::from_secs(self.interval)
    }
}

pub struct InfluxPlugin {
    config: InfluxConfig,
    sink: Sink,
    writer: Option<Arc<Writer>>,
    stats: Option<JoinHandle<()>>,
}

impl InfluxPlugin {
    pub fn new(config: InfluxConfig) -> Self {
        Self {
            sink: Sink::new(config.raw, config.interval()),
            config,
            writer: None,
            stats: None,
        }
    }
}

impl Plugin for InfluxPlugin {
    fn start<'a>(&'a mut self, ctx: &'a Context) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let writer = Arc::new(Writer::start(&self.config, Full::DropOldest).await?);
            if self.config.stats_interval > 0 {
                self.stats = Some(tokio::spawn(statistics(
                    writer.clone(),
                    ctx.state.clone(),
                    Duration::from_secs(self.config.stats_interval),
                )));
            }
            ctx.set_status(format!(
                "writing to {} / {}",
                self.config.url, self.config.database
            ));
            self.writer = Some(writer);
            Ok(())
        })
    }

    fn on_event<'a>(&'a mut self, event: &'a Event) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if let (Event::Telegram(t), Some(writer)) = (event, &self.writer) {
                for (target, point) in self.sink.points(&t.telegram, t.decoded.as_ref()) {
                    writer.push(target, &point).await;
                }
            }
            Ok(())
        })
    }

    fn stop(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Some(task) = self.stats.take() {
                task.abort();
                let _ = task.await;
            }
            if let Some(writer) = self.writer.take() {
                match Arc::try_unwrap(writer) {
                    Ok(writer) => writer.finish(Duration::from_secs(10)).await,
                    Err(_) => log::warn!("InfluxDB: unwritten points dropped at shutdown"),
                }
            }
        })
    }
}

/// Writes the adapter counters (per interval) every `every`.
async fn statistics(writer: Arc<Writer>, state: Arc<State>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    tick.tick().await;
    let mut last = state.status();
    loop {
        tick.tick().await;
        let now = state.status();
        let delta = |a: u64, b: u64| a.saturating_sub(b) as i64;
        let point = Point {
            measurement: "adapter".into(),
            tags: Vec::new(),
            fields: vec![
                (
                    "telegrams".into(),
                    FieldValue::Int(delta(now.telegrams, last.telegrams)),
                ),
                (
                    "decoded".into(),
                    FieldValue::Int(delta(now.decoded, last.decoded)),
                ),
                (
                    "unanswered".into(),
                    FieldValue::Int(delta(now.unanswered, last.unanswered)),
                ),
                (
                    "rejected".into(),
                    FieldValue::Int(delta(now.rejected, last.rejected)),
                ),
                (
                    "bus_errors".into(),
                    FieldValue::Int(delta(now.bus_errors, last.bus_errors)),
                ),
                (
                    "connected".into(),
                    FieldValue::Int(i64::from(now.connected)),
                ),
            ],
            time: SystemTime::now(),
        };
        writer.push(Target::Main, &point).await;
        last = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults() {
        let c: InfluxConfig = toml::from_str(
            r#"
url = "http://localhost:8086"
database = "ebus"
password_env = "NOT_SET_ANYWHERE_42"
"#,
        )
        .unwrap();
        assert!(!c.raw);
        assert_eq!(
            (c.interval, c.stats_interval, c.buffer),
            (300, 60, 1_000_000)
        );
        assert!(c.password().is_err());
        assert!(toml::from_str::<InfluxConfig>("url = \"x\"\ndatabase = \"y\"\ntypo = 1").is_err());
    }
}
