//! `openebus image ...`: offline tools for signed firmware images.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use openebus_image::esp::{self, EspError, EspImage};
use openebus_image::sign::{self, SignError};
use openebus_image::{
    Digest, Error as ImageError, Metadata, SLOT_COUNT, Slot, TRAILER_LEN, key_id, keys, slots,
    verify,
};

#[derive(Subcommand)]
pub enum ImageCommand {
    /// Generate a signing key pair (<name>.key secret, <name>.pub public)
    Keygen {
        /// Key name, used as file name
        name: String,
        /// Directory for the key files
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Sign an application image (or a merged full-flash image)
    Sign {
        /// Secret key file (<name>.key)
        #[arg(long)]
        key: PathBuf,
        /// Image to sign
        input: PathBuf,
        /// Output file (default: sign in place)
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Check structure and signatures of an image
    Verify {
        /// Trusted public key file (<name>.pub); may be repeated
        #[arg(long = "trust")]
        trust: Vec<PathBuf>,
        /// Directory with trusted public keys (all *.pub)
        #[arg(long)]
        keys_dir: Option<PathBuf>,
        /// Image to check
        image: PathBuf,
    },
    /// Show metadata, signature slots and ESP image info
    Show {
        /// Image to show
        image: PathBuf,
    },
}

/// Runs an image command; returns the process exit code.
pub fn run(command: ImageCommand) -> Result<i32> {
    match command {
        ImageCommand::Keygen { name, dir } => {
            let id = keygen(&name, &dir)?;
            println!("key id: {}", hex(&id));
            println!("secret: {}", dir.join(format!("{name}.key")).display());
            println!("public: {}", dir.join(format!("{name}.pub")).display());
            Ok(0)
        }
        ImageCommand::Sign { key, input, output } => {
            let out = output.unwrap_or_else(|| input.clone());
            let report = sign_file(&key, &input, &out)?;
            print!("{report}");
            println!("written: {}", out.display());
            Ok(0)
        }
        ImageCommand::Verify {
            trust,
            keys_dir,
            image,
        } => {
            let trusted = trusted_keys(&trust, keys_dir.as_deref())?;
            let data = read(&image)?;
            let (report, ok) =
                verify_report(&data, &trusted).with_context(|| format!("{}", image.display()))?;
            print!("{report}");
            Ok(if ok { 0 } else { 1 })
        }
        ImageCommand::Show { image } => {
            let data = read(&image)?;
            print!(
                "{}",
                show_report(&data).with_context(|| format!("{}", image.display()))?
            );
            Ok(0)
        }
    }
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("reading {}", path.display()))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// Keys

/// A trusted public key with the name of its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    pub name: String,
    pub key: [u8; 32],
}

fn create_new(path: &Path, secret: bool) -> Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    if secret {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = secret;
    o.open(path).with_context(|| {
        if path.exists() {
            format!("{} already exists, not overwriting", path.display())
        } else {
            format!("creating {}", path.display())
        }
    })
}

/// Writes `<dir>/<name>.key` and `<dir>/<name>.pub`; returns the key id.
pub fn keygen(name: &str, dir: &Path) -> Result<[u8; 8]> {
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        bail!("invalid key name {name:?}");
    }
    let secret_path = dir.join(format!("{name}.key"));
    let public_path = dir.join(format!("{name}.pub"));
    for p in [&secret_path, &public_path] {
        if p.exists() {
            bail!("{} already exists, not overwriting", p.display());
        }
    }
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let (secret, public) = keys::generate();
    let mut f = create_new(&secret_path, true)?;
    f.write_all(keys::format(&secret).as_bytes())
        .with_context(|| format!("writing {}", secret_path.display()))?;
    let mut f = create_new(&public_path, false)?;
    f.write_all(keys::format(&public).as_bytes())
        .with_context(|| format!("writing {}", public_path.display()))?;
    Ok(key_id(&public))
}

fn load_key_file(path: &Path) -> Result<[u8; 32]> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    keys::parse(&text).with_context(|| format!("{}", path.display()))
}

fn key_name(path: &Path) -> String {
    path.file_stem()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// All `*.pub` files of a directory, sorted by name.
pub fn load_keys_dir(dir: &Path) -> Result<Vec<TrustedKey>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("reading key directory {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "pub"))
        .collect();
    paths.sort();
    paths
        .iter()
        .map(|p| {
            Ok(TrustedKey {
                name: key_name(p),
                key: load_key_file(p)?,
            })
        })
        .collect()
}

/// First existing directory of the candidates for the default key directory.
pub fn pick_default_dir(candidates: &[PathBuf]) -> Option<&PathBuf> {
    candidates.iter().find(|p| p.is_dir())
}

fn default_keys_dir() -> Result<PathBuf> {
    // `firmware/keys` in the current directory (workspace root), else in the
    // workspace this tool was built from.
    let candidates = [
        PathBuf::from("firmware/keys"),
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../firmware/keys"),
    ];
    match pick_default_dir(&candidates) {
        Some(d) => Ok(d.clone()),
        None => bail!("no trusted keys given: use --trust <file.pub> or --keys-dir <dir>"),
    }
}

/// Collects the trusted keys from `--trust` files and `--keys-dir`.
pub fn trusted_keys(trust: &[PathBuf], keys_dir: Option<&Path>) -> Result<Vec<TrustedKey>> {
    let mut out = Vec::new();
    for p in trust {
        out.push(TrustedKey {
            name: key_name(p),
            key: load_key_file(p)?,
        });
    }
    match keys_dir {
        Some(d) => out.extend(load_keys_dir(d)?),
        None if trust.is_empty() => out.extend(load_keys_dir(&default_keys_dir()?)?),
        None => {}
    }
    if out.is_empty() {
        bail!("no trusted keys found");
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Sign

/// Signs `input` with the secret key file and writes `output` atomically.
/// Returns the report to print.
pub fn sign_file(key: &Path, input: &Path, output: &Path) -> Result<String> {
    let secret = load_key_file(key)?;
    let mut buf = read(input)?;
    let (range, signed) = sign::sign_merged(&mut buf, &secret).map_err(|e| match e {
        SignError::Image(ImageError::AppDescMagic | ImageError::BlockMagic) => anyhow::anyhow!(
            "{}: no openebus firmware block (image built by older firmware?), cannot sign",
            input.display()
        ),
        SignError::NoApp => anyhow::anyhow!(
            "{}: not an ESP application image (neither plain nor merged full-flash)",
            input.display()
        ),
        e => anyhow::anyhow!("{}: {e}", input.display()),
    })?;
    write_atomic(output, &buf, input)?;
    let mut s = String::new();
    if range.start != 0 {
        writeln!(s, "merged image: application at 0x{:x}", range.start)?;
    }
    writeln!(s, "slot:   {}", signed.slot)?;
    writeln!(s, "key id: {}", hex(&signed.key_id))?;
    write_metadata(&mut s, &Metadata::parse(&buf[range])?)?;
    Ok(s)
}

/// Writes through a temp file in the same directory and renames it; the
/// permissions of `like` are kept if it exists.
fn write_atomic(path: &Path, data: &[u8], like: &Path) -> Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = path.file_name().context("output has no file name")?;
    let tmp = dir.join(format!(
        ".{}.tmp{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let result = (|| -> Result<()> {
        fs::write(&tmp, data).with_context(|| format!("writing {}", tmp.display()))?;
        if let Ok(m) = fs::metadata(like) {
            let _ = fs::set_permissions(&tmp, m.permissions());
        }
        fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

// ---------------------------------------------------------------------------
// Show / verify

/// Unix seconds as `YYYY-MM-DD HH:MM:SS UTC`.
pub fn utc(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

fn write_metadata(s: &mut String, m: &Metadata) -> Result<()> {
    writeln!(s, "board:      {}", m.board)?;
    writeln!(s, "chip id:    {}", m.chip_id)?;
    writeln!(s, "version:    {}", m.version)?;
    writeln!(s, "channel:    {}", m.channel)?;
    writeln!(s, "commit:     {}", m.commit)?;
    writeln!(s, "dirty:      {}", if m.dirty() { "yes" } else { "no" })?;
    writeln!(s, "build time: {} ({})", utc(m.build_time), m.build_time)?;
    writeln!(s, "signed_len: {}", m.signed_len)?;
    Ok(())
}

/// The ESP application in `data` (plain or merged), validated.
fn app_of(data: &[u8]) -> Result<(std::ops::Range<usize>, EspImage, Option<EspError>)> {
    let range = esp::find_app(data).context(
        "not an ESP application image (neither a plain app image nor a merged full-flash image)",
    )?;
    let app = &data[range.clone()];
    let img = EspImage::parse(app).context("parsing ESP image")?;
    let problem = EspImage::validate(app).err();
    Ok((range, img, problem))
}

fn write_esp(
    s: &mut String,
    start: usize,
    img: &EspImage,
    problem: Option<EspError>,
) -> Result<()> {
    if start != 0 {
        writeln!(s, "merged image, application at 0x{start:x}")?;
    }
    writeln!(s, "esp chip id: {}", img.chip_id)?;
    writeln!(
        s,
        "esp image:  {} bytes, {} segments",
        img.len,
        img.segments.len()
    )?;
    for (i, seg) in img.segments.iter().enumerate() {
        writeln!(
            s,
            "  segment {i}: load 0x{:08x}, {} bytes",
            seg.load_addr,
            seg.data.len()
        )?;
    }
    let checksum_ok = !matches!(problem, Some(EspError::BadChecksum));
    writeln!(
        s,
        "checksum:   {}",
        if checksum_ok { "ok" } else { "WRONG" }
    )?;
    if img.hash_appended {
        let hash_ok = !matches!(problem, Some(EspError::BadHash));
        writeln!(s, "sha-256:    {}", if hash_ok { "ok" } else { "WRONG" })?;
    } else {
        writeln!(s, "sha-256:    none appended")?;
    }
    if let Some(p @ (EspError::Trailing | EspError::Truncated | EspError::Header)) = problem {
        writeln!(s, "problem:    {p}")?;
    }
    Ok(())
}

/// Whether the error means "this image has no openebus block".
fn no_block(e: ImageError) -> bool {
    matches!(e, ImageError::AppDescMagic | ImageError::BlockMagic)
}

pub fn show_report(data: &[u8]) -> Result<String> {
    let (range, img, problem) = app_of(data)?;
    let app = &data[range.clone()];
    let mut s = String::new();
    match Metadata::parse(app) {
        Ok(m) => {
            write_metadata(&mut s, &m)?;
            writeln!(s)?;
            writeln!(s, "signature slots:")?;
            for (i, slot) in slots(app)?.iter().enumerate() {
                if slot.is_empty() {
                    writeln!(s, "  {i}: empty")?;
                } else {
                    writeln!(s, "  {i}: key id {}", hex(&slot.key_id))?;
                }
            }
            writeln!(s)?;
        }
        Err(e) if no_block(e) => {
            writeln!(
                s,
                "no openebus firmware block: image was built by older firmware (or is not an openebus image); it carries no metadata and cannot be signed\n"
            )?;
        }
        Err(e) => bail!("invalid openebus firmware block: {e}"),
    }
    write_esp(&mut s, range.start, &img, problem)?;
    Ok(s)
}

/// Checks `data` against the trusted keys. Returns the report and whether
/// at least one slot holds a valid signature by a trusted key. A malformed
/// image is an error.
pub fn verify_report(data: &[u8], trusted: &[TrustedKey]) -> Result<(String, bool)> {
    let (range, img, problem) = app_of(data)?;
    if let Some(p) = problem {
        bail!("{p}");
    }
    let app = &data[range.clone()];
    let meta = match Metadata::parse(app) {
        Ok(m) => m,
        Err(e) if no_block(e) => {
            bail!("no openebus firmware block (image built by older firmware?)")
        }
        Err(e) => bail!("invalid openebus firmware block: {e}"),
    };
    let mut s = String::new();
    write_esp(&mut s, range.start, &img, None)?;
    writeln!(
        s,
        "image:      {} {} ({}, {})",
        meta.board, meta.version, meta.channel, meta.commit
    )?;
    let slot_list = slots(app)?;
    let used = slot_list.iter().filter(|s| !s.is_empty()).count();
    let mut any_valid = false;
    if used == 0 {
        writeln!(s, "no signatures")?;
    } else {
        if meta.signed_len as usize + TRAILER_LEN != app.len() {
            bail!(
                "signed_len {} does not match image size {}",
                meta.signed_len,
                app.len()
            );
        }
        let mut digest = Digest::new(meta.signed_len)?;
        digest.update(app);
        let digest = digest.finalize();
        let pub_keys: Vec<[u8; 32]> = trusted.iter().map(|k| k.key).collect();
        for (i, slot) in slot_list.iter().enumerate() {
            if slot.is_empty() {
                writeln!(s, "slot {i}: empty")?;
                continue;
            }
            // check this slot alone
            let mut single = [Slot {
                key_id: [0; 8],
                signature: [0; 64],
            }; SLOT_COUNT];
            single[i] = *slot;
            let known = trusted.iter().find(|k| key_id(&k.key) == slot.key_id);
            let status = match (known, verify(&digest, &single, &pub_keys)) {
                (_, Ok(by)) => {
                    any_valid = true;
                    let idx = by.keys().next().unwrap_or(0);
                    format!("valid, key file {}", trusted[idx].name)
                }
                (Some(k), Err(_)) => format!("INVALID signature (key {})", k.name),
                (None, Err(_)) => "unknown key (not trusted)".to_string(),
            };
            writeln!(s, "slot {i}: key id {}: {status}", hex(&slot.key_id))?;
        }
    }
    writeln!(
        s,
        "result:     {}",
        if any_valid {
            "OK, signed by a trusted key"
        } else {
            "FAILED, no valid signature by a trusted key"
        }
    )?;
    Ok((s, any_valid))
}

#[cfg(test)]
mod tests;
