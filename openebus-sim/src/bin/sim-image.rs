//! Writes an unsigned synthetic firmware image for the simulated adapter
//! (board `sim`, channel `dev`, no code), to be signed and published with
//! `openebus image sign` and `openebus image publish`: an update for the
//! simulator, e.g. in the browser tests of the web interface.

use std::path::PathBuf;

use clap::Parser;
use openebus_image::synthetic;
use openebus_sim::image::{BOARD, BUILD_TIME, CHANNEL, CHIP_ID};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// File to write.
    #[arg(long)]
    out: PathBuf,
    /// Version of the image.
    #[arg(long = "image-version", default_value = "2.0.0")]
    image_version: String,
    /// Build time (Unix seconds); default: a day after the simulator's own build.
    #[arg(long, default_value_t = BUILD_TIME + 86_400)]
    build_time: u64,
}

fn main() {
    let args = Args::parse();
    let image = synthetic::image(&synthetic::Spec {
        board: BOARD,
        chip_id: CHIP_ID,
        version: &args.image_version,
        channel: CHANNEL,
        commit: "9a8b7c6d",
        build_time: args.build_time,
        ..synthetic::Spec::default()
    });
    if let Err(e) = std::fs::write(&args.out, image) {
        eprintln!("{}: {e}", args.out.display());
        std::process::exit(1);
    }
}
