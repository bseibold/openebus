//! Compiles the definition library into definition images
//! (`ebus_decode::image`): `$OUT_DIR/base.oedi` (the general files of
//! `adapter.toml` only), `catalog.rs` (name, title and description of every
//! device file, `definitions/<maker>/*.toml`, in sorted order) and, with the
//! feature `full`, `library.oedi` (general files plus every device file as
//! a device type).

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
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let image = |defs: &ebus_decode::Definitions| {
        ebus_decode::image::write(defs.model(), ebus_decode::image::Select::All)
            .unwrap_or_else(|e| panic!("{e}"))
    };
    // the general definitions only: what the adapter has built in
    let general =
        ebus_decode::Definitions::load_with_types(&base, &[]).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(out_dir.join("base.oedi"), image(&general)).unwrap();
    let defs =
        ebus_decode::Definitions::load_with_types(&base, &refs).unwrap_or_else(|e| panic!("{e}"));
    // the catalog: every device type the definitions offer
    let mut catalog = String::from("pub static CATALOG: &[crate::CatalogEntry] = &[\n");
    for t in defs.model().types.iter() {
        catalog.push_str(&format!(
            "    crate::CatalogEntry {{ name: {:?}, title: {:?}, description: {:?} }},\n",
            t.name, t.title, t.description
        ));
    }
    catalog.push_str("];\n");
    std::fs::write(out_dir.join("catalog.rs"), catalog).unwrap();
    // the whole library as one image (feature `full`)
    let full = if std::env::var_os("CARGO_FEATURE_FULL").is_some() {
        image(&defs)
    } else {
        Vec::new()
    };
    std::fs::write(out_dir.join("library.oedi"), full).unwrap();
}
