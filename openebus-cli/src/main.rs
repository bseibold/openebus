//! `openebus`: command line tool for openebus adapters.

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use openebus::{Byte, Client, ConfigUpdate, Event, Request};

mod definitions;
mod image;

#[derive(Parser)]
#[command(
    version,
    about,
    after_help = "Offline tools (no adapter needed): openebus image --help, openebus definitions --help"
)]
struct Cli {
    /// Device: host name, IP address, or full URL (ws://host/ws)
    device: String,
    #[command(subcommand)]
    command: Command,
}

/// `openebus image ...`: offline tools for signed firmware images.
#[derive(Parser)]
#[command(version, about = "Offline tools for signed firmware images")]
struct ImageCli {
    #[command(subcommand)]
    command: image::ImageCommand,
}

/// `openebus definitions ...`: offline tools for device definition files.
#[derive(Parser)]
#[command(version, about = "Offline tools for device definition files")]
struct DefinitionsCli {
    #[command(subcommand)]
    command: definitions::DefinitionsCommand,
}

#[derive(Subcommand)]
enum Command {
    /// Show telegrams and bus events
    Monitor,
    /// Send a telegram (hex bytes) and print the response
    Send {
        /// Destination address
        dst: String,
        /// Primary command
        pb: String,
        /// Secondary command
        sb: String,
        /// Data bytes, e.g. 0d0100
        #[arg(default_value = "")]
        data: String,
    },
    /// Show or change settings
    Config {
        /// Enable or disable sending
        #[arg(long)]
        tx: Option<OnOff>,
        /// Own master address (hex)
        #[arg(long)]
        address: Option<String>,
        /// Lockout counter maximum (0..=25)
        #[arg(long)]
        lockout: Option<u8>,
        /// Retries after lost arbitration
        #[arg(long)]
        retries: Option<u8>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

fn url(device: &str) -> String {
    if device.contains("://") {
        device.to_string()
    } else {
        format!("ws://{device}/ws")
    }
}

fn hex_bytes(s: &str) -> Result<Vec<u8>> {
    openebus_api::parse_hex(s).with_context(|| format!("not hex bytes: {s:?}"))
}

fn hex_byte(s: &str) -> Result<u8> {
    match hex_bytes(s)?.as_slice() {
        [b] => Ok(*b),
        _ => bail!("not a single hex byte: {s:?}"),
    }
}

/// Time of day (UTC) with milliseconds.
fn clock(time: std::time::SystemTime) -> String {
    let ms = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let s = ms / 1000;
    format!(
        "{:02}:{:02}:{:02}.{:03}",
        s / 3600 % 24,
        s / 60 % 60,
        s % 60,
        ms % 1000
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    // `openebus image ...` is offline and takes no device argument
    if std::env::args_os().nth(1).is_some_and(|a| a == "image") {
        let cli = ImageCli::parse_from(
            ["openebus image".into()]
                .into_iter()
                .chain(std::env::args_os().skip(2)),
        );
        std::process::exit(image::run(cli.command)?);
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "definitions")
    {
        let cli = DefinitionsCli::parse_from(
            ["openebus definitions".into()]
                .into_iter()
                .chain(std::env::args_os().skip(2)),
        );
        std::process::exit(definitions::run(cli.command)?);
    }
    let cli = Cli::parse();
    let url = url(&cli.device);
    let client = Client::connect(&url)
        .await
        .with_context(|| format!("connecting to {url}"))?;
    let info = client.info();
    eprintln!("connected: {} (firmware {})", info.board, info.firmware);
    // sending and changing settings need the device password, if one is set
    let writes = match &cli.command {
        Command::Monitor => false,
        Command::Send { .. } => true,
        Command::Config {
            tx,
            address,
            lockout,
            retries,
        } => tx.is_some() || address.is_some() || lockout.is_some() || retries.is_some(),
    };
    if writes && info.login_required {
        let password = std::env::var("OPENEBUS_PASSWORD")
            .context("the device needs a password: set OPENEBUS_PASSWORD")?;
        client.login(&password).await.context("login")?;
    }

    match cli.command {
        Command::Monitor => {
            let mut events = client.events();
            loop {
                match events.recv().await {
                    Ok(Event::Telegram(t)) => println!("{} {t}", clock(t.time)),
                    Ok(Event::BusError { time, error }) => {
                        println!("{} error: {error}", clock(time))
                    }
                    Ok(Event::Signal(signal)) => {
                        println!("signal {}", if signal { "present" } else { "lost" })
                    }
                    Ok(Event::Config(c)) => println!("settings changed: {c:?}"),
                    Ok(Event::Disconnected) => bail!("disconnected"),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        eprintln!("({n} events dropped)")
                    }
                    Err(_) => bail!("disconnected"),
                }
            }
        }
        Command::Send { dst, pb, sb, data } => {
            let request = Request::new(
                hex_byte(&dst)?,
                hex_byte(&pb)?,
                hex_byte(&sb)?,
                &hex_bytes(&data)?,
            )?;
            match client.send(request).await? {
                Some(response) => println!("{}", hex(&response)),
                None => println!("ok"),
            }
        }
        Command::Config {
            tx,
            address,
            lockout,
            retries,
        } => {
            let update = ConfigUpdate {
                address: address.as_deref().map(hex_byte).transpose()?.map(Byte),
                tx_enabled: tx.map(|t| matches!(t, OnOff::On)),
                lockout,
                retries,
            };
            let config = if update == ConfigUpdate::default() {
                client.config().await?
            } else {
                client.set_config(update).await?
            };
            println!("address:  {:02x}", config.address.0);
            println!(
                "sending:  {}",
                if config.tx_enabled {
                    "enabled"
                } else {
                    "disabled"
                }
            );
            println!("lockout:  {}", config.lockout);
            println!("retries:  {}", config.retries);
        }
    }
    Ok(())
}
