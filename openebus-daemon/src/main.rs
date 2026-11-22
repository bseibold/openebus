//! openebus-daemon: collects eBUS telegrams, decodes them, serves the web UI and
//! API, and runs the plugins (InfluxDB, MQTT).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use openebus_daemon::adapter::{connect, connect_ready};
use openebus_daemon::config::Config;
use openebus_daemon::util::{hex_bytes, millis, parse_utc};
use openebus_daemon::{bus, client, clock, plugin, plugins, web, wolf};
use ebus_decode::{Definitions, Frame};
use openebus::{Adapter, Event};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    /// Configuration file
    #[arg(short, long, default_value = "openebus-daemon.toml")]
    config: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run the daemon: collect from the adapter, serve the web UI and API,
    /// run the plugins
    Run,
    /// Check the configuration, definitions and plugin settings
    CheckConfig,
    /// Show telegrams and their decoded values, without writing anything
    Monitor,
    /// Set the clock of a controller to the current local time (Central
    /// European time) with 07 01, then report its offset from its next 07 00.
    /// Sends through the running daemon (needs a user with send permission),
    /// or with --direct over an own adapter connection.
    SetTime {
        /// Master address of the controller (hex), checked afterwards
        #[arg(long, default_value = "30", value_parser = parse_hex_byte)]
        controller: u8,
        /// Address to send 07 01 to (hex); default: the controller
        #[arg(long, value_parser = parse_hex_byte)]
        dst: Option<u8>,
        /// Only show the telegram
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        link: LinkArgs,
    },
    /// Read a register of a Wolf device (50 22 with checksum) and print its
    /// value
    WolfRead {
        /// Slave address of the device (hex), e.g. 08 for the heat pump
        #[arg(value_parser = parse_hex_byte)]
        dst: u8,
        /// Register number (decimal)
        register: u16,
        #[command(flatten)]
        link: LinkArgs,
    },
    /// Write a register of a Wolf device (50 23 with checksum, to the master
    /// address of the device), then read it back
    WolfWrite {
        /// Slave address of the device (hex); the write goes to its master
        /// address (slave - 5)
        #[arg(value_parser = parse_hex_byte)]
        dst: u8,
        /// Register number (decimal)
        register: u16,
        /// Raw 16-bit value: decimal (may be negative) or 0x hex
        #[arg(allow_hyphen_values = true, value_parser = parse_raw_value)]
        value: u16,
        /// Only show the telegram
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        link: LinkArgs,
    },
    /// Send one telegram from the own master address and print the response;
    /// through the running daemon, or with --direct over an own connection
    Send {
        /// Destination address (hex)
        #[arg(value_parser = parse_hex_byte)]
        dst: u8,
        /// Primary command (hex)
        #[arg(value_parser = parse_hex_byte)]
        pb: u8,
        /// Secondary command (hex)
        #[arg(value_parser = parse_hex_byte)]
        sb: u8,
        /// Data bytes (hex, e.g. cc0c00)
        #[arg(default_value = "")]
        data: String,
        #[command(flatten)]
        link: LinkArgs,
    },
    /// Hash a password for an [[api.user]] (reads it from the terminal or stdin)
    HashPassword,
    /// Print the API description (OpenAPI JSON)
    Openapi,
    /// Decode one telegram, e.g. "3008502203cc0c00 / 025300"
    Decode { telegram: String },
}

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp_millis()
        .init();
    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    let definitions = Definitions::load(&config.definitions)?;
    match cli.command {
        Command::Run => run(config, definitions).await,
        Command::CheckConfig => {
            for p in config.plugins.iter().filter(|p| p.enabled) {
                plugins::create(p)?;
                println!("plugin {} ({}): ok", p.id(), p.name);
            }
            println!("configuration and definitions: ok");
            Ok(())
        }
        Command::Monitor => monitor(config, definitions).await,
        Command::Decode { telegram } => decode(&definitions, &telegram),
        Command::WolfRead {
            dst,
            register,
            link,
        } => {
            let mut link = Link::open(&config, &link).await?;
            let value = wolf_read(&mut link, dst, register).await?;
            println!(
                "{register} = {value} ({:#06x}, signed {})",
                value, value as i16
            );
            Ok(())
        }
        Command::WolfWrite {
            dst,
            register,
            value,
            dry_run,
            link,
        } => wolf_write(&config, &link, dst, register, value, dry_run).await,
        Command::SetTime {
            controller,
            dst,
            dry_run,
            link,
        } => {
            set_time(
                &config,
                &link,
                controller,
                dst.unwrap_or(controller),
                dry_run,
            )
            .await
        }
        Command::Send {
            dst,
            pb,
            sb,
            data,
            link,
        } => send(&config, &link, dst, pb, sb, &data).await,
        Command::HashPassword => hash_password(),
        Command::Openapi => {
            use utoipa::OpenApi;
            println!("{}", web::ApiDoc::openapi().to_pretty_json()?);
            Ok(())
        }
    }
}

fn parse_raw_value(s: &str) -> Result<u16, String> {
    let err = || format!("not a 16-bit value: {s}");
    if let Some(hex) = s.strip_prefix("0x") {
        return u16::from_str_radix(hex, 16).map_err(|_| err());
    }
    match s.parse::<i32>() {
        Ok(v) if (-32768..=65535).contains(&v) => Ok(v as u16),
        _ => Err(err()),
    }
}

async fn wolf_read(link: &mut Link, dst: u8, register: u16) -> Result<u16> {
    let request = openebus::Request::new(dst, 0x50, 0x22, &wolf::read_data(register))?;
    let response = link.send(request).await?.context("no response")?;
    let bytes = hex_bytes(&response).context("bad response")?;
    match bytes.as_slice() {
        [lo, hi, ..] => Ok(u16::from_le_bytes([*lo, *hi])),
        _ => anyhow::bail!("short response {response}"),
    }
}

async fn wolf_write(
    config: &Config,
    link: &LinkArgs,
    dst: u8,
    register: u16,
    value: u16,
    dry_run: bool,
) -> Result<()> {
    let master = wolf::master_of(dst);
    let request = openebus::Request::new(master, 0x50, 0x23, &wolf::write_data(register, value))?;
    if dry_run {
        println!("{request:02x?}");
        return Ok(());
    }
    let mut link = Link::open(config, link).await?;
    let before = wolf_read(&mut link, dst, register).await?;
    link.send(request)
        .await
        .with_context(|| format!("writing {register} to {master:02x}"))?;
    let after = wolf_read(&mut link, dst, register).await?;
    println!("{register}: {before} -> {after} (written {value})");
    if after != value {
        anyhow::bail!("register {register} reads {after} after writing {value}");
    }
    Ok(())
}

fn parse_hex_byte(s: &str) -> Result<u8, String> {
    u8::from_str_radix(s.trim_start_matches("0x"), 16).map_err(|_| format!("not a hex byte: {s}"))
}

fn bcd(x: i64) -> u8 {
    (((x / 10) << 4) | (x % 10)) as u8
}

fn from_bcd(b: u8) -> i64 {
    i64::from(b >> 4) * 10 + i64::from(b & 0x0f)
}

/// Current local time as milliseconds since the epoch "in local time".
fn local_now() -> i64 {
    let utc = millis(SystemTime::now());
    utc + clock::central_europe_offset(utc)
}

/// Data of 07 01 (§3.3.2): ss mm hh dd mm ww yy, outside temperature (none).
fn set_time_data(local: i64) -> [u8; 9] {
    let c = clock::civil(local);
    [
        bcd(c.second),
        bcd(c.minute),
        bcd(c.hour),
        bcd(c.day),
        bcd(c.month),
        bcd(c.weekday),
        bcd(c.year % 100),
        0x00,
        0x80,
    ]
}

/// Local time (ms) in the data of a 07 00 broadcast.
fn broadcast_time(data: &[u8]) -> Option<i64> {
    let [_, _, s, mi, h, d, mo, _, y] = data.get(..9)?.try_into().ok()?;
    let days = parse_utc(&format!(
        "20{:02}-{:02}-{:02}",
        from_bcd(y),
        from_bcd(mo),
        from_bcd(d)
    ))
    .ok()?;
    Some(days + ((from_bcd(h) * 60 + from_bcd(mi)) * 60 + from_bcd(s)) * 1000)
}

/// How `send` and `set-time` reach the bus.
#[derive(Debug, Clone, clap::Args)]
struct LinkArgs {
    /// Own connection to the adapter instead of the daemon (stop the daemon
    /// first)
    #[arg(long)]
    direct: bool,
    #[command(flatten)]
    api: client::ApiArgs,
}

enum Link {
    Direct(Box<dyn Adapter>),
    Daemon(client::Client),
}

impl Link {
    async fn open(config: &Config, args: &LinkArgs) -> Result<Self> {
        Ok(if args.direct {
            Self::Direct(connect_ready(&config.adapter).await?)
        } else {
            Self::Daemon(client::Client::new(&args.api, &config.api)?)
        })
    }

    async fn send(&mut self, request: openebus::Request) -> Result<Option<String>> {
        let hex = |r: Vec<u8>| r.iter().map(|b| format!("{b:02x}")).collect::<String>();
        Ok(match self {
            Self::Direct(adapter) => adapter.send(request).await?.map(hex),
            Self::Daemon(client) => {
                client
                    .send(request.dst, request.pb, request.sb, request.data.as_slice())
                    .await?
            }
        })
    }

    /// The local time of the next 07 00 broadcast of `controller` after
    /// `after` (ms), and when it was received (ms, UTC).
    async fn next_time_broadcast(&mut self, controller: u8, after: i64) -> Result<(i64, i64)> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
        let timeout = || anyhow::anyhow!("no 07 00 from {controller:02x} within 90 s");
        match self {
            Self::Direct(adapter) => loop {
                let event = tokio::time::timeout_at(deadline, adapter.next_event())
                    .await
                    .map_err(|_| timeout())??;
                if let Event::Telegram(t) = event
                    && (t.src, t.pb, t.sb) == (controller, 0x07, 0x00)
                    && let Some(time) = broadcast_time(&t.data)
                {
                    return Ok((time, millis(t.time)));
                }
            },
            Self::Daemon(client) => loop {
                let src = format!("{controller:02x}");
                for t in client.telegrams(100).await? {
                    if t.time > after
                        && t.src == src
                        && (t.pb.as_str(), t.sb.as_str()) == ("07", "00")
                        && let Some(time) = hex_bytes(&t.data).as_deref().and_then(broadcast_time)
                    {
                        return Ok((time, t.time));
                    }
                }
                if tokio::time::Instant::now() > deadline {
                    return Err(timeout());
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            },
        }
    }
}

async fn send(config: &Config, link: &LinkArgs, dst: u8, pb: u8, sb: u8, data: &str) -> Result<()> {
    let data = hex_bytes(data).context("data must be hex bytes")?;
    let request = openebus::Request::new(dst, pb, sb, &data)?;
    let mut link = Link::open(config, link).await?;
    match link.send(request).await? {
        Some(response) => println!("response: {response}"),
        None => println!("sent"),
    }
    Ok(())
}

async fn set_time(
    config: &Config,
    link: &LinkArgs,
    controller: u8,
    dst: u8,
    dry_run: bool,
) -> Result<()> {
    if dry_run {
        let request = openebus::Request::new(dst, 0x07, 0x01, &set_time_data(local_now()))?;
        println!("{request:02x?}");
        return Ok(());
    }
    let mut link = Link::open(config, link).await?;
    // send at the start of a second
    let wait = 1000 - local_now().rem_euclid(1000);
    tokio::time::sleep(Duration::from_millis(wait as u64)).await;
    let local = local_now();
    let request = openebus::Request::new(dst, 0x07, 0x01, &set_time_data(local))?;
    link.send(request)
        .await
        .with_context(|| format!("sending 07 01 to {dst:02x}"))?;
    log::info!("set {dst:02x} to {} (local time)", clock::format(local));
    let sent = millis(SystemTime::now());
    let (time, received) = link.next_time_broadcast(controller, sent).await?;
    let local = received + clock::central_europe_offset(received);
    log::info!(
        "{controller:02x} now says {}, {:+.1} s from local time",
        clock::format(time),
        (time - local) as f64 / 1000.0
    );
    Ok(())
}

fn hash_password() -> Result<()> {
    use std::io::IsTerminal;
    let password = if std::io::stdin().is_terminal() {
        let p = rpassword::prompt_password("password: ")?;
        if rpassword::prompt_password("again: ")? != p {
            bail!("the passwords differ");
        }
        p
    } else {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        line.trim_end_matches(['\r', '\n']).to_string()
    };
    if password.is_empty() {
        bail!("empty password");
    }
    println!("{}", web::auth::hash_password(&password)?);
    Ok(())
}

/// Resolves when the process is asked to stop (Ctrl-C or SIGTERM).
async fn shutdown_signal() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("signal handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}

async fn run(config: Config, definitions: Definitions) -> Result<()> {
    let auth = web::auth::Auth::new(&config.api)?;
    let address =
        std::net::SocketAddr::new(
            config.api.listen.parse().with_context(|| {
                format!("[api] listen: not an IP address: {}", config.api.listen)
            })?,
            config.api.port,
        );
    // check all plugin settings before starting anything
    let mut created = Vec::new();
    for p in config.plugins.iter().filter(|p| p.enabled) {
        created.push((p.id().to_string(), p.name.clone(), plugins::create(p)?));
    }

    let categories = definitions.categories().iter().map(Into::into).collect();
    let definitions = Arc::new(definitions);
    let state = Arc::new(web::state::State::new(config.api.telegram_history));
    let (sender, commands) = bus::Sender::channel();
    let mut host = plugin::Host::new(
        config.plugin_queue,
        definitions.clone(),
        state.clone(),
        sender.clone(),
    );
    for (id, name, p) in created {
        host.add(&id, &name, p);
    }

    let adapter = config.adapter.clone();
    let connect: bus::Connect = Box::new(move || {
        let adapter = adapter.clone();
        Box::pin(async move { connect(&adapter).await })
    });
    let outputs = bus::Outputs {
        definitions,
        state: state.clone(),
        plugins: host.sender(),
    };
    let bus = bus::run(connect, outputs, commands);

    let (stop_web, web_stopped) = tokio::sync::oneshot::channel::<()>();
    let registry = host.registry();
    let web = async {
        if !config.api.enabled {
            return std::future::pending().await;
        }
        let app = Arc::new(web::App {
            state,
            categories,
            auth,
            sender,
            plugins: registry,
        });
        web::serve(app, address, async {
            let _ = web_stopped.await;
        })
        .await
    };
    tokio::pin!(web);
    let result = tokio::select! {
        _ = bus => unreachable!(),
        r = &mut web => r.and_then(|()| Err(anyhow::anyhow!("web server stopped"))),
        _ = shutdown_signal() => {
            log::info!("stopping");
            let _ = stop_web.send(());
            let _ = tokio::time::timeout(Duration::from_secs(5), &mut web).await;
            Ok(())
        }
    };
    host.shutdown().await;
    result
}

async fn monitor(config: Config, definitions: Definitions) -> Result<()> {
    let mut adapter = connect(&config.adapter).await?;
    eprintln!("connected: {}", adapter.describe());
    loop {
        match adapter.next_event().await? {
            Event::Telegram(t) => {
                let frame = Frame {
                    src: t.src,
                    dst: t.dst,
                    pb: t.pb,
                    sb: t.sb,
                    data: &t.data,
                    response: t.response.as_deref(),
                };
                match definitions.decode(&frame) {
                    Some(d) => {
                        let values: Vec<String> = d
                            .readings
                            .iter()
                            .map(|r| {
                                format!("{}={}{}", r.name, r.value, r.unit.as_deref().unwrap_or(""))
                            })
                            .collect();
                        println!("{t}  {}/{}: {}", d.device, d.message, values.join(" "));
                    }
                    None => println!("{t}"),
                }
            }
            Event::BusError { error, .. } => println!("error: {error}"),
            Event::Signal(s) => println!("signal {}", if s { "present" } else { "lost" }),
            Event::Config(_) | Event::Disconnected => {}
        }
    }
}

fn decode(definitions: &Definitions, telegram: &str) -> Result<()> {
    let parse = |s: &str| -> Result<Vec<u8>> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        if !s.len().is_multiple_of(2) {
            bail!("odd number of hex digits: {s}");
        }
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).with_context(|| format!("not hex: {s}")))
            .collect()
    };
    let (command, response) = match telegram.split_once('/') {
        Some((c, r)) => (parse(c)?, Some(parse(r)?)),
        None => (parse(telegram)?, None),
    };
    if command.len() < 5 || command[4] as usize != command.len() - 5 {
        bail!("expected QQ ZZ PB SB NN and NN data bytes");
    }
    if let Some(r) = &response
        && (r.is_empty() || r[0] as usize != r.len() - 1)
    {
        bail!("expected response NN and NN data bytes");
    }
    let frame = Frame {
        src: command[0],
        dst: command[1],
        pb: command[2],
        sb: command[3],
        data: &command[5..],
        response: response.as_deref().map(|r| &r[1..]),
    };
    match definitions.decode(&frame) {
        Some(d) => {
            println!("{} ({})", d.device, d.message);
            for r in d.readings {
                println!(
                    "  {} = {} {}",
                    r.name,
                    r.value,
                    r.unit.as_deref().unwrap_or("")
                );
            }
        }
        None => println!("no definition matches"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_time_telegram() {
        // Saturday 2026-11-21 19:12:10 local
        let local = parse_utc("2026-11-21 19:12:10").unwrap();
        assert_eq!(
            set_time_data(local),
            [0x10, 0x12, 0x19, 0x21, 0x11, 0x06, 0x26, 0x00, 0x80]
        );
        // a recorded 07 00 of the controller
        let data = [0x00, 0x80, 0x10, 0x12, 0x19, 0x21, 0x11, 0x06, 0x26];
        assert_eq!(broadcast_time(&data), Some(local));
        assert_eq!(broadcast_time(&data[..8]), None);
    }
}
