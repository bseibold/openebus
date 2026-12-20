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
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let args = Args::parse();
    let handle = match Sim::start_with(
        args.listen,
        Options {
            ui: args.ui,
            auto_button: !args.manual_button,
            replay_interval: (!args.no_replay)
                .then(|| std::time::Duration::from_millis(args.replay_ms.max(1))),
            ..Options::default()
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
