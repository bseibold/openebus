//! Writing to InfluxDB 1.x (HTTP `/write`, line protocol).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use super::InfluxConfig;

/// A field value.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Float(f64),
    Int(i64),
    Text(String),
}

/// One point in line protocol.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    pub measurement: String,
    pub tags: Vec<(String, String)>,
    pub fields: Vec<(String, FieldValue)>,
    pub time: SystemTime,
}

fn escape(out: &mut String, s: &str, special: &[char]) {
    for c in s.chars() {
        if c == '\\' || special.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
}

impl Point {
    /// The line (without newline); `None` if no field can be written.
    pub fn to_line(&self) -> Option<String> {
        let mut out = String::new();
        escape(&mut out, &self.measurement, &[',', ' ']);
        for (k, v) in &self.tags {
            if v.is_empty() {
                continue;
            }
            out.push(',');
            escape(&mut out, k, &[',', '=', ' ']);
            out.push('=');
            escape(&mut out, v, &[',', '=', ' ']);
        }
        let mut first = true;
        for (k, v) in &self.fields {
            if matches!(v, FieldValue::Float(f) if !f.is_finite()) {
                continue;
            }
            out.push(if first { ' ' } else { ',' });
            first = false;
            escape(&mut out, k, &[',', '=', ' ']);
            out.push('=');
            match v {
                FieldValue::Float(f) => {
                    let _ = write!(out, "{f}");
                }
                FieldValue::Int(i) => {
                    let _ = write!(out, "{i}i");
                }
                FieldValue::Text(t) => {
                    out.push('"');
                    escape(&mut out, t, &['"']);
                    out.push('"');
                }
            }
        }
        if first {
            return None;
        }
        let ms = self
            .time
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let _ = write!(out, " {ms}");
        Some(out)
    }
}

/// Where a line goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Main,
    Raw,
}

/// What to do when the buffer is full.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// Drop the oldest points (live data: the bus does not wait).
    DropOldest,
    /// Make [`Writer::push`] wait (replay: nothing may be lost).
    Wait,
}

/// Sends points to InfluxDB in the background, in batches, retrying while
/// it is unreachable.
pub struct Writer {
    tx: mpsc::Sender<(Target, String)>,
    task: JoinHandle<()>,
}

const BATCH: usize = 5000;
const FLUSH_AFTER: Duration = Duration::from_secs(1);

/// HTTP access to InfluxDB.
pub struct Endpoint {
    client: reqwest::Client,
    base: String,
    config: InfluxConfig,
    password: Option<String>,
}

impl Endpoint {
    pub fn new(config: &InfluxConfig) -> Result<Self> {
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_secs(120))
                .build()?,
            base: config.url.trim_end_matches('/').to_string(),
            password: config.password()?,
            config: config.clone(),
        })
    }

    fn auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match (&self.config.username, &self.password) {
            (Some(u), p) => req.query(&[("u", u.as_str()), ("p", p.as_deref().unwrap_or(""))]),
            _ => req,
        }
    }

    pub fn database(&self, target: Target) -> &str {
        match target {
            Target::Main => &self.config.database,
            Target::Raw => self
                .config
                .raw_database
                .as_deref()
                .unwrap_or(&self.config.database),
        }
    }

    /// Runs an InfluxQL statement (in `db`, if given); returns the first
    /// result (`{"series": [...]}`), with times in milliseconds.
    pub async fn query(&self, db: Option<&str>, q: &str) -> Result<serde_json::Value> {
        let mut params = vec![("q", q), ("epoch", "ms")];
        if let Some(db) = db {
            params.push(("db", db));
        }
        let req = self
            .client
            .post(format!("{}/query", self.base))
            .query(&params);
        let resp = self.auth(req).send().await?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("{q}: {status} {text}");
        }
        let mut json: serde_json::Value =
            serde_json::from_str(&text).with_context(|| format!("{q}: {text}"))?;
        let result = json["results"][0].take();
        if let Some(e) = result.get("error") {
            bail!("{q}: {e}");
        }
        if result.get("partial").and_then(|p| p.as_bool()) == Some(true) {
            bail!("{q}: partial result (too many rows)");
        }
        Ok(result)
    }

    /// Writes `lines` to the database of `target`. `Ok(false)` if InfluxDB
    /// rejected the data (retrying would not help).
    async fn write(&self, target: Target, lines: &[String]) -> Result<bool> {
        let mut params = vec![("db", self.database(target)), ("precision", "ms")];
        if target == Target::Raw
            && let Some(rp) = &self.config.raw_retention_policy
        {
            params.push(("rp", rp));
        }
        let req = self
            .client
            .post(format!("{}/write", self.base))
            .query(&params)
            .body(lines.join("\n"));
        let resp = self.auth(req).send().await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(true);
        }
        let text = resp.text().await.unwrap_or_default();
        if status.is_client_error() {
            log::error!("InfluxDB rejected {} line(s): {status} {text}", lines.len());
            return Ok(false);
        }
        bail!("{status} {text}")
    }
}

impl Writer {
    /// Starts the writer, which creates the database(s) if needed. With
    /// [`Full::Wait`] (tools) that happens now and fails if InfluxDB is
    /// unreachable; with [`Full::DropOldest`] (daemon) in the background,
    /// retrying until InfluxDB is there.
    pub async fn start(config: &InfluxConfig, full: Full) -> Result<Self> {
        let endpoint = Endpoint::new(config)?;
        let mut databases = vec![endpoint.database(Target::Main).to_string()];
        if config.raw {
            databases.push(endpoint.database(Target::Raw).to_string());
        }
        databases.dedup();
        if full == Full::Wait {
            create_databases(&endpoint, &databases).await?;
            databases.clear();
        }
        let (tx, rx) = mpsc::channel(BATCH * 2);
        let capacity = config.buffer.max(BATCH);
        let task = tokio::spawn(async move {
            let mut retry = Duration::from_secs(1);
            while let Err(e) = create_databases(&endpoint, &databases).await {
                log::warn!("{e:#}; retrying in {retry:?}");
                tokio::time::sleep(retry).await;
                retry = (retry * 2).min(Duration::from_secs(60));
            }
            run(endpoint, rx, capacity, full).await
        });
        Ok(Self { tx, task })
    }

    /// Queues a point.
    pub async fn push(&self, target: Target, point: &Point) {
        if let Some(line) = point.to_line() {
            // fails only after the task ended, which happens on shutdown
            let _ = self.tx.send((target, line)).await;
        }
    }

    /// Writes everything still queued and stops. Gives up after `timeout`.
    pub async fn finish(self, timeout: Duration) {
        drop(self.tx);
        if tokio::time::timeout(timeout, self.task).await.is_err() {
            log::warn!("InfluxDB: unwritten points dropped at shutdown");
        }
    }
}

async fn create_databases(endpoint: &Endpoint, databases: &[String]) -> Result<()> {
    for db in databases {
        endpoint
            .query(None, &format!("CREATE DATABASE \"{db}\""))
            .await
            .with_context(|| format!("InfluxDB at {}", endpoint.base))?;
    }
    Ok(())
}

async fn run(
    endpoint: Endpoint,
    mut rx: mpsc::Receiver<(Target, String)>,
    capacity: usize,
    full: Full,
) {
    let mut buffer: VecDeque<(Target, String)> = VecDeque::new();
    let mut open = true;
    let mut retry = Duration::from_secs(1);
    let mut dropped = 0u64;
    loop {
        // collect until a batch is full, the flush time passed or input ended
        let deadline = tokio::time::Instant::now() + FLUSH_AFTER;
        while open && buffer.len() < BATCH {
            if full == Full::Wait && buffer.len() >= capacity {
                break;
            }
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Ok(Some(item)) => buffer.push_back(item),
                Ok(None) => open = false,
                Err(_) => break,
            }
        }
        // live data: keep receiving while InfluxDB is down, dropping the oldest
        if full == Full::DropOldest {
            while let Ok(item) = rx.try_recv() {
                buffer.push_back(item);
            }
            while buffer.len() > capacity {
                buffer.pop_front();
                dropped += 1;
            }
            if dropped > 0 && dropped.is_power_of_two() {
                log::warn!("InfluxDB: {dropped} point(s) dropped (buffer full)");
            }
        }
        if buffer.is_empty() {
            if !open {
                return;
            }
            continue;
        }

        // one batch per target, oldest first
        let target = buffer[0].0;
        let lines: Vec<String> = buffer
            .iter()
            .filter(|(t, _)| *t == target)
            .take(BATCH)
            .map(|(_, l)| l.clone())
            .collect();
        match endpoint.write(target, &lines).await {
            Ok(_) => {
                retry = Duration::from_secs(1);
                let mut n = lines.len();
                buffer.retain(|(t, _)| {
                    if n > 0 && *t == target {
                        n -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
            Err(e) => {
                log::warn!(
                    "InfluxDB write failed ({} point(s) waiting): {e:#}; retrying in {retry:?}",
                    buffer.len()
                );
                tokio::time::sleep(retry).await;
                retry = (retry * 2).min(Duration::from_secs(60));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(fields: Vec<(&str, FieldValue)>) -> Point {
        Point {
            measurement: "heat pump".into(),
            tags: vec![
                ("a=b".into(), "x,y".into()),
                ("empty".into(), String::new()),
            ],
            fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            time: UNIX_EPOCH + Duration::from_millis(1234),
        }
    }

    #[test]
    fn line_protocol() {
        let p = point(vec![
            ("t", FieldValue::Float(8.3)),
            ("n", FieldValue::Float(141.0)),
            ("c", FieldValue::Int(-3)),
            ("s", FieldValue::Text("a \"b\" \\".into())),
            ("nan", FieldValue::Float(f64::NAN)),
        ]);
        assert_eq!(
            p.to_line().unwrap(),
            r#"heat\ pump,a\=b=x\,y t=8.3,n=141,c=-3i,s="a \"b\" \\" 1234"#
        );
        assert_eq!(
            point(vec![("nan", FieldValue::Float(f64::NAN))]).to_line(),
            None
        );
    }
}
