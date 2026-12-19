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
    /// Build definition files for adapters: <out-dir>/<maker>/<type>.oedf and
    /// <out-dir>/index.json (the layout an update server serves below
    /// <server>/definitions/v1/); signed with --key (needed for the update
    /// server), else unsigned (for uploading to an adapter)
    Build {
        /// The general definitions the device files use (a file with
        /// `library` and `include`); default: categories.toml and
        /// standard/*.toml of the definitions directory
        #[arg(long)]
        base: Option<PathBuf>,
        /// Directory with the device files (<maker>/<type>.toml)
        #[arg(long, default_value = ".")]
        definitions: PathBuf,
        /// Private key file to sign with; read once, so it may be a pipe
        #[arg(long)]
        key: Option<PathBuf>,
        /// Output directory (created if needed)
        #[arg(long)]
        out_dir: PathBuf,
        /// Types to build (maker/type); default: all device files
        types: Vec<String>,
    },
    /// Check the device files: each builds into a valid definition image,
    /// and no device type has two different values under one name; exit
    /// code 1 if not
    Check {
        /// As for build
        #[arg(long)]
        base: Option<PathBuf>,
        /// Directory with the device files (<maker>/<type>.toml)
        #[arg(long, default_value = ".")]
        definitions: PathBuf,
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

/// The general files of a definitions directory as a base file (a temporary
/// file with `library` and `include`): `categories.toml` and
/// `standard/*.toml`, whichever exist.
fn default_base(definitions: &Path) -> Result<tempfile_path::TempPath> {
    let dir = fs::canonicalize(definitions)
        .with_context(|| format!("reading {}", definitions.display()))?;
    let mut include = Vec::new();
    if dir.join("categories.toml").is_file() {
        include.push("categories".to_string());
    }
    if let Ok(entries) = fs::read_dir(dir.join("standard")) {
        let mut standard: Vec<String> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "toml"))
            .map(|p| format!("standard/{}", p.file_stem().unwrap().to_string_lossy()))
            .collect();
        standard.sort();
        include.extend(standard);
    }
    let text = format!(
        "library = {}\ninclude = {}\n",
        toml_string(&dir.to_string_lossy()),
        format_args!(
            "[{}]",
            include
                .iter()
                .map(|i| toml_string(i))
                .collect::<Vec<_>>()
                .join(", ")
        )
    );
    tempfile_path::TempPath::write("base.toml", &text)
}

fn toml_string(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

/// A file removed again when dropped.
mod tempfile_path {
    use std::path::{Path, PathBuf};

    pub struct TempPath(PathBuf);

    impl TempPath {
        pub fn write(name: &str, text: &str) -> anyhow::Result<Self> {
            let dir = std::env::temp_dir().join(format!("openebus-{}", std::process::id()));
            std::fs::create_dir_all(&dir)?;
            let path = dir.join(name);
            std::fs::write(&path, text)?;
            Ok(Self(path))
        }
    }

    impl std::ops::Deref for TempPath {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempPath {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            if let Some(dir) = self.0.parent() {
                let _ = std::fs::remove_dir(dir);
            }
        }
    }
}

/// The base file: `--base`, or the general files of the definitions.
enum Base {
    Given(PathBuf),
    Default(tempfile_path::TempPath),
}

impl Base {
    fn new(base: Option<PathBuf>, definitions: &Path) -> Result<Self> {
        Ok(match base {
            Some(b) => Self::Given(b),
            None => Self::Default(default_base(definitions)?),
        })
    }

    fn path(&self) -> &Path {
        match self {
            Self::Given(p) => p,
            Self::Default(t) => t,
        }
    }
}

/// Values of one device type with the same name but different fields: they
/// would share an MQTT topic and id (Home Assistant) and a row on the values
/// page. The values of a device: its own file's messages and registers, and
/// the general ones; equal fields (e.g. of the read and the write command of
/// a register) count once.
pub fn name_clashes(defs: &Definitions) -> Vec<String> {
    use ebus_decode::table::Scope;
    use std::collections::BTreeMap;
    let model = defs.model();
    let mut clashes = Vec::new();
    for (t, kind) in model.types.iter().enumerate() {
        let t = t as u16;
        // name -> (field -> where)
        let mut names: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        for m in &model.messages {
            if m.device.is_some() || m.device_type.is_some_and(|d| d != t) {
                continue;
            }
            for f in &m.fields {
                names
                    .entry(f.name.clone())
                    .or_default()
                    .entry(format!("{f:?}"))
                    .or_insert_with(|| format!("message {} ({:02x} {:02x})", m.name, m.pb, m.sb));
            }
        }
        for r in &model.registers {
            for g in &r.groups {
                let ours = match g.scope {
                    Scope::Any => g.device.is_none(),
                    Scope::Type(d) => d == t,
                    Scope::Address(_) => false,
                };
                if !ours {
                    continue;
                }
                for e in &g.entries {
                    for f in &e.fields {
                        names
                            .entry(f.name.clone())
                            .or_default()
                            .entry(format!("{f:?}"))
                            .or_insert_with(|| format!("register {} key {}", r.name, e.key));
                    }
                }
            }
        }
        for (name, fields) in names {
            if fields.len() > 1 {
                let places: Vec<&String> = fields.values().collect();
                clashes.push(format!("{}: {name}: {places:?}", kind.name));
            }
        }
    }
    clashes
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
            let private = match &key {
                Some(key) => {
                    let text = fs::read_to_string(key)
                        .with_context(|| format!("reading {}", key.display()))?;
                    Some(
                        keys::parse_private_pem(&text)
                            .with_context(|| format!("{}", key.display()))?,
                    )
                }
                None => None,
            };
            let base = Base::new(base, &definitions)?;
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
                let data = image_of(base.path(), name)?;
                let parsed = Image::new(data.as_slice()).map_err(|e| anyhow::anyhow!("{e}"))?;
                parsed.check().map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
                let (_, title, description) = parsed.device_type(0);
                let (title, description) = (title.to_string(), description.to_string());
                let (file, digest) = match &private {
                    Some(private) => {
                        let (file, signed) = openebus_image::sign::sign_blob(&data, private)
                            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
                        (file, signed.digest)
                    }
                    // a bare image: only for uploads (the server needs signed files)
                    None => {
                        let digest = openebus_image::blob::digest(&data);
                        (data, digest)
                    }
                };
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
                    "sha256": hex(&digest),
                }));
            }
            let index = json!({ "version": 1, "types": index });
            let path = out_dir.join("index.json");
            fs::write(&path, serde_json::to_string_pretty(&index)? + "\n")?;
            println!("index: {}", path.display());
            Ok(0)
        }
        DefinitionsCommand::Check { base, definitions } => {
            let base = Base::new(base, &definitions)?;
            let all = device_types(&definitions)?;
            let mut problems = Vec::new();
            for name in &all {
                if !openebus_device::defs::valid_type_name(name) {
                    problems.push(format!(
                        "{name}: invalid type name (maker/type: a-z, 0-9, - and _)"
                    ));
                    continue;
                }
                match image_of(base.path(), name).and_then(|data| {
                    let parsed = Image::new(data.as_slice()).map_err(|e| anyhow::anyhow!("{e}"))?;
                    parsed.check().map_err(|e| anyhow::anyhow!("{e}"))
                }) {
                    Ok(()) => {}
                    Err(e) => problems.push(format!("{name}: {e:#}")),
                }
            }
            let refs: Vec<&str> = all.iter().map(String::as_str).collect();
            match Definitions::load_with_types(base.path(), &refs) {
                Ok(defs) => problems.extend(name_clashes(&defs)),
                Err(e) => problems.push(format!("loading all types: {e}")),
            }
            if problems.is_empty() {
                println!("{} device types ok", all.len());
                Ok(0)
            } else {
                for p in &problems {
                    eprintln!("{p}");
                }
                eprintln!("{} problems", problems.len());
                Ok(1)
            }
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
