//! ebus-influx-tools: InfluxDB work outside the daemon, with the settings of
//! the `influxdb` plugin in the daemon's configuration: decode the stored raw
//! telegrams again, find the meaning of unknown values.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use openebus_daemon::clock;
use openebus_daemon::config::Config;
use openebus_daemon::plugins::influxdb::sink::{RAW_MEASUREMENT, Sink};
use openebus_daemon::plugins::influxdb::stored::RawHistory;
use openebus_daemon::plugins::influxdb::write::{Endpoint, Full, Target, Writer};
use openebus_daemon::plugins::influxdb::{InfluxConfig, correlate};
use openebus_daemon::util::{millis, parse_utc};
use ebus_decode::{Definitions, Frame};
use openebus::{Adapter, Event};

#[derive(Parser)]
#[command(
    version,
    about = "InfluxDB tools for openebus-daemon: decode stored telegrams again, correlate unknown values"
)]
struct Cli {
    /// Configuration file of the daemon
    #[arg(short, long, default_value = "openebus-daemon.toml")]
    config: PathBuf,
    /// The `[[plugin]]` entry with the InfluxDB settings (its id)
    #[arg(long, default_value = "influxdb")]
    plugin: String,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Decode the stored undecoded telegrams again (after changing the
    /// definitions) and write the values
    Redecode {
        /// Start (UTC, e.g. 2024-01-01 or 2024-01-01T12:00); default: oldest
        #[arg(long)]
        from: Option<String>,
        /// End, exclusive (UTC); default: now
        #[arg(long)]
        to: Option<String>,
        /// Delete the decoded values of the time range first, so that values
        /// renamed or removed in the definitions disappear
        #[arg(long)]
        replace: bool,
    },
    /// Compare unknown values with known measurements to find their meaning
    Correlate {
        /// Fields as measurement.field; default: all reg_* fields
        fields: Vec<String>,
        /// Days to compare
        #[arg(long, default_value_t = 30)]
        days: i64,
        /// End of the period (UTC); default: now
        #[arg(long)]
        until: Option<String>,
        /// Minutes per averaged point
        #[arg(long, default_value_t = 5)]
        bucket: i64,
        /// Largest time shift tried between the two series, in minutes
        #[arg(long, default_value_t = 30)]
        max_lag: i64,
        /// Best matches shown per field
        #[arg(long, default_value_t = 3)]
        top: usize,
        /// Reference measurements; relative to the configuration file
        #[arg(long, default_value = "references.toml")]
        references: PathBuf,
        /// Compare only with the reference measurements, not with eBUS values
        #[arg(long)]
        external: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();
    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    let entry = config.plugin(&cli.plugin).with_context(|| {
        format!(
            "no enabled [[plugin]] {} in {}",
            cli.plugin,
            cli.config.display()
        )
    })?;
    if entry.name != "influxdb" {
        bail!("[[plugin]] {} is not an influxdb plugin", cli.plugin);
    }
    let influx: InfluxConfig = entry.parse()?;
    let definitions = Definitions::load(&config.definitions)?;
    match cli.command {
        Command::Redecode { from, to, replace } => {
            redecode(&influx, &definitions, from, to, replace).await
        }
        Command::Correlate {
            fields,
            days,
            until,
            bucket,
            max_lag,
            top,
            references,
            external,
        } => {
            let references = match cli.config.parent() {
                Some(dir) if references.is_relative() => dir.join(references),
                _ => references,
            };
            let to = match until {
                Some(t) => parse_utc(&t)?,
                None => millis(SystemTime::now()),
            };
            let opts = CorrelateOptions {
                range: (to - days * 86_400_000, to),
                bucket_ms: bucket * 60_000,
                max_lag: max_lag / bucket.max(1),
                top,
                external,
            };
            correlate_fields(&influx, &references, fields, opts).await
        }
    }
}

/// Decodes all events of `adapter` and writes them, waiting for InfluxDB
/// when it is slow (nothing is dropped).
async fn feed(
    config: &InfluxConfig,
    definitions: &Definitions,
    adapter: &mut dyn Adapter,
    raw: bool,
) -> Result<()> {
    let writer = Writer::start(config, Full::Wait).await?;
    let mut sink = Sink::new(raw, config.interval());
    let (mut n, mut decoded) = (0u64, 0u64);
    let result = loop {
        match adapter.next_event().await {
            Ok(Event::Telegram(t)) => {
                n += 1;
                if n.is_multiple_of(1_000_000) {
                    log::info!("{n} telegrams, at {}", clock::format(millis(t.time)));
                }
                let frame = Frame {
                    src: t.src,
                    dst: t.dst,
                    pb: t.pb,
                    sb: t.sb,
                    data: &t.data,
                    response: t.response.as_deref(),
                };
                let d = definitions.decode(&frame);
                decoded += u64::from(d.is_some());
                for (target, point) in sink.points(&t, d.as_ref()) {
                    writer.push(target, &point).await;
                }
            }
            Ok(_) => {}
            Err(openebus::Error::Closed) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    writer.finish(Duration::from_secs(3600)).await;
    log::info!("{n} telegrams, {decoded} decoded");
    result.with_context(|| adapter.describe())
}

async fn redecode(
    config: &InfluxConfig,
    definitions: &Definitions,
    from: Option<String>,
    to: Option<String>,
    replace: bool,
) -> Result<()> {
    let endpoint = Endpoint::new(config)?;
    let from = match from {
        Some(f) => parse_utc(&f)?,
        None => match RawHistory::first_time(&endpoint).await? {
            Some(t) => t,
            None => bail!("no stored telegrams"),
        },
    };
    let to = match to {
        Some(t) => parse_utc(&t)?,
        None => millis(SystemTime::now()) + 1,
    };
    log::info!(
        "decoding stored telegrams {} .. {}",
        clock::format(from),
        clock::format(to)
    );
    if replace {
        let db = endpoint.database(Target::Main).to_string();
        let result = endpoint.query(Some(&db), "SHOW MEASUREMENTS").await?;
        let names: Vec<String> = result["series"][0]["values"]
            .as_array()
            .map(|rows| {
                rows.iter()
                    .filter_map(|r| r[0].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        for name in names {
            if name == "adapter" || name == RAW_MEASUREMENT {
                continue;
            }
            log::info!("deleting {name} in this range");
            let q = format!(
                "DELETE FROM \"{}\" WHERE time >= {from}ms AND time < {to}ms",
                name.replace('"', "\\\"")
            );
            endpoint.query(Some(&db), &q).await?;
        }
    }
    let mut stored = RawHistory::new(endpoint, from, to);
    feed(config, definitions, &mut stored, false).await
}

struct CorrelateOptions {
    range: (i64, i64),
    bucket_ms: i64,
    /// In buckets.
    max_lag: i64,
    top: usize,
    external: bool,
}

async fn correlate_fields(
    config: &InfluxConfig,
    references: &std::path::Path,
    fields: Vec<String>,
    opts: CorrelateOptions,
) -> Result<()> {
    use correlate::{Series, best_fit, fetch};

    let endpoint = Endpoint::new(config)?;
    let db = endpoint.database(Target::Main).to_string();
    let all = correlate::fields(&endpoint).await?;
    let targets: Vec<(String, String)> = if fields.is_empty() {
        all.iter()
            .filter(|(_, f)| f.starts_with("reg_"))
            .cloned()
            .collect()
    } else {
        fields
            .iter()
            .map(|f| {
                f.split_once('.')
                    .map(|(m, f)| (m.to_string(), f.to_string()))
                    .with_context(|| format!("expected measurement.field: {f}"))
            })
            .collect::<Result<_>>()?
    };

    // references: the configured measurements and the named eBUS values
    let mut refs: Vec<(String, Series)> = Vec::new();
    for r in correlate::load_references(references)? {
        let series = fetch(
            &endpoint,
            &r.database,
            &r.measurement,
            &r.field,
            r.condition.as_deref(),
            opts.range,
            opts.bucket_ms,
        )
        .await
        .with_context(|| format!("reference {}", r.name))?;
        refs.push((r.name, series));
    }
    let ebus_refs = all
        .iter()
        .filter(|(_, f)| !opts.external && !f.starts_with("reg_"));
    for (m, f) in ebus_refs {
        let series = fetch(&endpoint, &db, m, f, None, opts.range, opts.bucket_ms).await?;
        refs.push((format!("{m}.{f}"), series));
    }
    refs.retain(|(_, s)| s.len() >= 30);

    let minutes = opts.bucket_ms / 60_000;
    for (m, f) in targets {
        let x = fetch(&endpoint, &db, &m, &f, None, opts.range, opts.bucket_ms).await?;
        println!("{m}.{f}: {}", correlate::summary(&x));
        let mut fits: Vec<_> = refs
            .iter()
            .filter(|(name, _)| *name != format!("{m}.{f}"))
            .filter_map(|(name, y)| Some((name, best_fit(&x, y, opts.bucket_ms, opts.max_lag)?)))
            .collect();
        fits.sort_by(|a, b| b.1.r.abs().total_cmp(&a.1.r.abs()));
        for (name, fit) in fits.iter().take(opts.top) {
            println!(
                "    r = {:+.3}  {name} ≈ {:.6} · x {:+.3}   lag {:+} min, {} points",
                fit.r,
                fit.factor,
                fit.offset,
                fit.lag * minutes,
                fit.n
            );
        }
    }
    Ok(())
}
