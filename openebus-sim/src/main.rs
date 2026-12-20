//! The host simulator of the openebus adapter: serves the adapter's HTTP
//! API (and, with `--ui`, its web interface) on a TCP port.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use openebus_sim::{Options, Sim};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Directory of a built web interface to serve (e.g. firmware-ui/dist).
    #[arg(long)]
    ui: Option<PathBuf>,
    /// Do not confirm the button by itself (nothing presses it then).
    #[arg(long)]
    manual_button: bool,
    /// Milliseconds between two telegrams of the simulated bus.
    #[arg(long, default_value_t = 2000)]
    replay_ms: u64,
    /// No simulated bus: no telegrams, no values.
    #[arg(long)]
    no_replay: bool,
    /// Default update server (http://host[:port][/path]; TLS is not
    /// simulated): firmware updates and device definitions are fetched from
    /// there.
    #[arg(long)]
    update_server: Option<String>,
    /// Public key (PEM) trusted for firmware images, as the keys compiled
    /// into the firmware; may be given more than once.
    #[arg(long = "firmware-key")]
    firmware_keys: Vec<PathBuf>,
    /// Public key (PEM) trusted for device definitions; may be given more
    /// than once.
    #[arg(long = "definitions-key")]
    definitions_keys: Vec<PathBuf>,
}

/// The key id of the public key in the PEM file `path`.
fn key_id(path: &PathBuf) -> Result<[u8; 32], String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let key = openebus_image::keys::parse_public_pem(&text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    openebus_image::keys::key_id(&key).map_err(|e| format!("{}: {e}", path.display()))
}

fn key_ids(paths: &[PathBuf]) -> Vec<[u8; 32]> {
    paths
        .iter()
        .map(|p| {
            key_id(p).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(1);
            })
        })
        .collect()
}

fn main() {
    // stderr, and the buffer behind GET /api/log
    let stderr =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).build();
    log::set_max_level(stderr.filter());
    openebus_sim::install_logger(Some(Box::new(stderr)));
    let args = Args::parse();
    let handle = match Sim::start_with(
        args.listen,
        Options {
            ui: args.ui,
            auto_button: !args.manual_button,
            replay_interval: (!args.no_replay)
                .then(|| std::time::Duration::from_millis(args.replay_ms.max(1))),
            update_server: args.update_server,
            firmware_keys: key_ids(&args.firmware_keys),
            definitions_keys: key_ids(&args.definitions_keys),
        },
    ) {
        Ok(handle) => handle,
        Err(e) => {
            eprintln!("cannot start the simulator on {}: {e}", args.listen);
            std::process::exit(1);
        }
    };
    eprintln!("simulated adapter on {}", handle.url());
    loop {
        std::thread::park();
    }
}
