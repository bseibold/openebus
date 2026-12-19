//! Compiles the adapter's built-in definitions (the general files of
//! `adapter.toml`) into a definition image (`ebus_decode::image`):
//! `$OUT_DIR/base.oedi`.

use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let base = dir.join("adapter.toml");
    println!("cargo::rerun-if-changed={}", base.display());
    println!("cargo::rerun-if-changed={}", dir.join("base").display());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let general =
        ebus_decode::Definitions::load_with_types(&base, &[]).unwrap_or_else(|e| panic!("{e}"));
    let image = ebus_decode::image::write(general.model(), ebus_decode::image::Select::All)
        .unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(out_dir.join("base.oedi"), image).unwrap();
}
