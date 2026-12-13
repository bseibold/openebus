//! `openebus definitions ...`: build, sign and check device definition files
//! for adapters (definition images, `ebus_decode::image`; signature as for
//! firmware images, `openebus_image::blob`). See docs/definitions.md.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use ebus_decode::Definitions;
use ebus_decode::image::{self, Image, Select};
use openebus_image::Outcome;
use openebus_image::keys;
use serde_json::json;

use crate::image::trusted_keys;

#[derive(Subcommand)]
pub enum DefinitionsCommand {
    /// Build signed definition files for adapters: <out-dir>/<maker>/<type>.oedf
    /// and <out-dir>/index.json (the layout an update server serves below
    /// <base>/definitions/v1/)
    Build {
        /// The adapter's general definitions (adapter.toml)
        #[arg(long, default_value = "openebus-library/adapter.toml")]
        base: PathBuf,
        /// Directory with the device files (<maker>/<type>.toml)
        #[arg(long, default_value = "definitions")]
        definitions: PathBuf,
        /// Private key file to sign with; read once, so it may be a pipe
        #[arg(long)]
        key: PathBuf,
        /// Output directory (created if needed)
        #[arg(long)]
        out_dir: PathBuf,
        /// Types to build (maker/type); default: all device files
        types: Vec<String>,
    },
    /// Show a definition file and check its signature; exit code 1 unless a trusted key signed it
    Verify {
        /// Trusted public key file (<name>.pub.pem); may be repeated
        #[arg(long = "trust")]
        trust: Vec<PathBuf>,
        /// Directory with trusted public keys (all *.pub.pem)
        #[arg(long)]
        keys_dir: Option<PathBuf>,
        /// Definition file
        file: PathBuf,
    },
}

/// Device files below `dir`: `maker/type`, sorted (`standard` is general).
pub fn device_types(dir: &Path) -> Result<Vec<String>> {
    let mut types = Vec::new();
    for maker in fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))? {
        let maker = maker?.path();
        if !maker.is_dir() || maker.file_name().is_some_and(|n| n == "standard") {
            continue;
        }
        for file in fs::read_dir(&maker)? {
            let file = file?.path();
            if file.extension().is_some_and(|e| e == "toml") {
                types.push(format!(
                    "{}/{}",
                    maker.file_name().unwrap().to_string_lossy(),
                    file.file_stem().unwrap().to_string_lossy()
                ));
            }
        }
    }
    types.sort();
    Ok(types)
}

/// The definition image of type `name` (its own definitions, without the
/// general ones of `base`, which the adapter has built in).
pub fn image_of(base: &Path, name: &str) -> Result<Vec<u8>> {
    let defs = Definitions::load_with_types(base, &[name])
        .map_err(|e| anyhow::anyhow!("{e}"))
        .with_context(|| format!("loading {name}"))?;
    image::write(defs.model(), Select::Type(0))
        .map_err(|e| anyhow::anyhow!("{e}"))
        .with_context(|| format!("writing the image of {name}"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Runs a definitions command; returns the process exit code.
pub fn run(command: DefinitionsCommand) -> Result<i32> {
    match command {
        DefinitionsCommand::Build {
            base,
            definitions,
            key,
            out_dir,
            types,
        } => {
            let text =
                fs::read_to_string(&key).with_context(|| format!("reading {}", key.display()))?;
            let private =
                keys::parse_private_pem(&text).with_context(|| format!("{}", key.display()))?;
            let all = device_types(&definitions)?;
            let types = if types.is_empty() { all.clone() } else { types };
            let mut index = Vec::new();
            for name in &types {
                if !openebus_device::defs::valid_type_name(name) {
                    bail!("invalid type name {name:?} (maker/type: a-z, 0-9, - and _)");
                }
                if !all.contains(name) {
                    bail!("no device file {name}.toml in {}", definitions.display());
                }
                let data = image_of(&base, name)?;
                let parsed = Image::new(data.as_slice()).map_err(|e| anyhow::anyhow!("{e}"))?;
                parsed.check().map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
                let (_, title, description) = parsed.device_type(0);
                let (title, description) = (title.to_string(), description.to_string());
                let (file, signed) = openebus_image::sign::sign_blob(&data, &private)
                    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                let path = out_dir.join(format!("{name}.oedf"));
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(&path, &file).with_context(|| format!("writing {}", path.display()))?;
                println!("{name}: {} bytes, {}", file.len(), path.display());
                index.push(json!({
                    "name": name,
                    "title": title,
                    "description": description,
                    "file": format!("{name}.oedf"),
                    "size": file.len(),
                    "sha256": hex(&signed.digest),
                }));
            }
            let index = json!({ "version": 1, "types": index });
            let path = out_dir.join("index.json");
            fs::write(&path, serde_json::to_string_pretty(&index)? + "\n")?;
            println!("index: {}", path.display());
            Ok(0)
        }
        DefinitionsCommand::Verify {
            trust,
            keys_dir,
            file,
        } => {
            let trusted = trusted_keys(&trust, keys_dir.as_deref())?;
            let ids: Vec<[u8; 32]> = trusted.iter().map(|k| k.id).collect();
            let bytes = fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let Some((data, report)) = openebus_image::blob::verify(&bytes, &ids) else {
                bail!("{}: not a signed definition file", file.display());
            };
            let parsed = Image::new(data).map_err(|e| anyhow::anyhow!("{e}"))?;
            parsed.check().map_err(|e| anyhow::anyhow!("{e}"))?;
            if parsed.types() != 1 {
                bail!("{}: not one device type", file.display());
            }
            let (name, title, _) = parsed.device_type(0);
            println!("type:        {name}");
            println!("title:       {title}");
            println!(
                "data:        {} bytes, {} fields, {} strings",
                data.len(),
                parsed.fields(),
                parsed.strings()
            );
            println!("sha256:      {}", hex(&openebus_image::blob::digest(data)));
            for k in report.signed_by() {
                println!("signed by:   {}", trusted[k].name);
            }
            if report.outcome() == Outcome::Signed {
                Ok(0)
            } else {
                println!("not signed by a trusted key");
                Ok(1)
            }
        }
    }
}
