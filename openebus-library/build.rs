//! Compiles the definition library into `$OUT_DIR/library.rs`: the general
//! files of `adapter.toml` plus every device file (`definitions/<maker>/*.toml`)
//! as a device type, in sorted order.

use std::path::{Path, PathBuf};

fn device_files(library: &Path) -> Vec<String> {
    let mut types = Vec::new();
    for maker in std::fs::read_dir(library).expect("definitions directory") {
        let maker = maker.unwrap().path();
        if !maker.is_dir() || maker.file_name().is_some_and(|n| n == "standard") {
            continue;
        }
        for file in std::fs::read_dir(&maker).unwrap() {
            let file = file.unwrap().path();
            if file.extension().is_some_and(|e| e == "toml") {
                types.push(format!(
                    "{}/{}",
                    maker.file_name().unwrap().to_str().unwrap(),
                    file.file_stem().unwrap().to_str().unwrap()
                ));
            }
        }
    }
    types.sort();
    types
}

fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let base = dir.join("adapter.toml");
    let library = dir.join("../definitions");
    println!("cargo::rerun-if-changed={}", base.display());
    println!("cargo::rerun-if-changed={}", library.display());
    let types = device_files(&library);
    for t in &types {
        println!(
            "cargo::rerun-if-changed={}",
            library.join(format!("{t}.toml")).display()
        );
    }
    let refs: Vec<&str> = types.iter().map(String::as_str).collect();
    let defs =
        ebus_decode::Definitions::load_with_types(&base, &refs).unwrap_or_else(|e| panic!("{e}"));
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("library.rs");
    std::fs::write(
        &out,
        ebus_decode::codegen::module(defs.library(), "LIBRARY"),
    )
    .unwrap();
}
