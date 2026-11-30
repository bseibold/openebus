//! `openebus image ...`: offline tools for signed firmware images.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use openebus_image::esp::{self, EspError, EspImage};
use openebus_image::keys::{self, RsaPrivateKey, RsaPublicKey};
use openebus_image::sign::{self, SignError};
use openebus_image::{
    APP_DESC_MAGIC, APP_DESC_OFFSET, BLOCK_COUNT, BlockStatus, Digest, Error as ImageError,
    Metadata, SECTOR_SIZE, SigBlock, parse_sector, verify_block_signature, verify_sector,
};

/// Flash offset of the application in a merged full-flash image.
const MERGED_APP_OFFSET: usize = 0x10000;

#[derive(Subcommand)]
pub enum ImageCommand {
    /// Generate a signing key pair (<name>.pem private, <name>.pub.pem public)
    Keygen {
        /// Key name, used as file name
        name: String,
        /// Directory for the key files
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Sign application images: adds a signature block (co-signs if already signed)
    Sign {
        /// Private key file (<name>.pem); read once, so it may be a pipe
        /// (e.g. `--key <(gpg --decrypt release-1.pem.gpg)`)
        #[arg(long)]
        key: PathBuf,
        /// Images to sign
        #[arg(required = true)]
        inputs: Vec<PathBuf>,
        /// Output file, for one image (default: sign in place)
        #[arg(short, long, conflicts_with = "out_dir")]
        output: Option<PathBuf>,
        /// Write the signed images into this directory, under their names
        #[arg(long)]
        out_dir: Option<PathBuf>,
    },
    /// Check structure and signatures of an image; exit code 1 unless a trusted key signed it
    Verify {
        /// Trusted public key file (<name>.pub.pem, or a private key); may be repeated
        #[arg(long = "trust")]
        trust: Vec<PathBuf>,
        /// Directory with trusted public keys (all *.pub.pem)
        #[arg(long)]
        keys_dir: Option<PathBuf>,
        /// Image to check
        image: PathBuf,
    },
    /// Show ESP image info, app descriptor, metadata and signature blocks
    Show {
        /// Image to show
        image: PathBuf,
    },
    /// Put a signed image on an update server directory (see docs/updates.md):
    /// <dir>/<board>/<channel>/<file>.bin and manifest.json
    Publish {
        /// Directory the server serves (created if needed)
        #[arg(long)]
        server_dir: PathBuf,
        /// Signed application image
        image: PathBuf,
    },
    /// Print the key id (Secure Boot public key digest) of a key file
    KeyId {
        /// Public or private key file (PEM)
        key: PathBuf,
    },
}

/// Runs an image command; returns the process exit code.
pub fn run(command: ImageCommand) -> Result<i32> {
    match command {
        ImageCommand::Keygen { name, dir } => {
            let id = keygen(&name, &dir)?;
            println!("key id: {}", hex(&id));
            println!("secret: {}", dir.join(format!("{name}.pem")).display());
            println!("public: {}", dir.join(format!("{name}.pub.pem")).display());
            Ok(0)
        }
        ImageCommand::Sign {
            key,
            inputs,
            output,
            out_dir,
        } => {
            if output.is_some() && inputs.len() > 1 {
                bail!("--output takes one image; for several use --out-dir");
            }
            let text =
                fs::read_to_string(&key).with_context(|| format!("reading {}", key.display()))?;
            let private =
                keys::parse_private_pem(&text).with_context(|| format!("{}", key.display()))?;
            if let Some(dir) = &out_dir {
                fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
            }
            for input in &inputs {
                let out = match (&output, &out_dir) {
                    (Some(o), _) => o.clone(),
                    (None, Some(dir)) => dir.join(
                        input
                            .file_name()
                            .with_context(|| format!("{}: no file name", input.display()))?,
                    ),
                    (None, None) => input.clone(),
                };
                let report = sign_with(&private, input, &out)?;
                print!("{report}");
                println!("written: {}", out.display());
            }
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
            // key names are a convenience: use the default directory if there is one
            let known = default_keys_dir()
                .and_then(|d| load_keys_dir(&d))
                .unwrap_or_default();
            print!(
                "{}",
                show_report(&data, &known).with_context(|| format!("{}", image.display()))?
            );
            Ok(0)
        }
        ImageCommand::Publish { server_dir, image } => {
            print!("{}", publish(&server_dir, &image)?);
            Ok(0)
        }
        ImageCommand::KeyId { key } => {
            println!("{}", hex(&key_id_of_file(&key)?));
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

/// A trusted public key: the name of its file and its key id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedKey {
    pub name: String,
    pub id: [u8; 32],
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

/// Writes `<dir>/<name>.pem` and `<dir>/<name>.pub.pem`; returns the key id.
pub fn keygen(name: &str, dir: &Path) -> Result<[u8; 32]> {
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        bail!("invalid key name {name:?}");
    }
    let secret_path = dir.join(format!("{name}.pem"));
    let public_path = dir.join(format!("{name}.pub.pem"));
    for p in [&secret_path, &public_path] {
        if p.exists() {
            bail!("{} already exists, not overwriting", p.display());
        }
    }
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let private = keys::generate()?;
    let public = private.to_public_key();
    let mut f = create_new(&secret_path, true)?;
    f.write_all(keys::private_pem(&private).as_bytes())
        .with_context(|| format!("writing {}", secret_path.display()))?;
    let mut f = create_new(&public_path, false)?;
    f.write_all(keys::public_pem(&public).as_bytes())
        .with_context(|| format!("writing {}", public_path.display()))?;
    Ok(keys::key_id(&public)?)
}

fn load_public_key(path: &Path) -> Result<RsaPublicKey> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    keys::parse_public_pem(&text).with_context(|| format!("{}", path.display()))
}

fn key_id_of_file(path: &Path) -> Result<[u8; 32]> {
    keys::key_id(&load_public_key(path)?).with_context(|| format!("{}", path.display()))
}

/// Key name of a file: the file name without `.pem` and `.pub`.
fn key_name(path: &Path) -> String {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    let name = name.strip_suffix(".pem").unwrap_or(&name);
    name.strip_suffix(".pub").unwrap_or(name).to_string()
}

fn trusted_key(path: &Path) -> Result<TrustedKey> {
    Ok(TrustedKey {
        name: key_name(path),
        id: key_id_of_file(path)?,
    })
}

/// All `*.pub.pem` files of a directory, sorted by name.
pub fn load_keys_dir(dir: &Path) -> Result<Vec<TrustedKey>> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .with_context(|| format!("reading key directory {}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".pub.pem"))
        })
        .collect();
    paths.sort();
    paths.iter().map(|p| trusted_key(p)).collect()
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
        None => bail!("no trusted keys given: use --trust <file.pub.pem> or --keys-dir <dir>"),
    }
}

/// Collects the trusted keys from `--trust` files and `--keys-dir`.
pub fn trusted_keys(trust: &[PathBuf], keys_dir: Option<&Path>) -> Result<Vec<TrustedKey>> {
    let mut out = trust
        .iter()
        .map(|p| trusted_key(p))
        .collect::<Result<Vec<_>>>()?;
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

/// A friendly refusal for what is not a plain application image.
fn check_not_merged(data: &[u8]) -> Result<()> {
    let has_app = |at: usize| {
        data.get(at..)
            .is_some_and(|app| esp::walk_slice(app).is_ok() && EspImage::has_app_descriptor(app))
    };
    if !has_app(0) && has_app(MERGED_APP_OFFSET) {
        bail!(
            "this is a merged full-flash image (application at 0x{MERGED_APP_OFFSET:x}); \
             signatures belong to the application image: sign the output of \
             `espflash save-image` (without --merge) and write bootloader, partition table and \
             application separately"
        );
    }
    Ok(())
}

/// Signs `input` with the private key file and writes `output` atomically.
/// Returns the report to print.
#[cfg(test)]
pub fn sign_file(key: &Path, input: &Path, output: &Path) -> Result<String> {
    let text = fs::read_to_string(key).with_context(|| format!("reading {}", key.display()))?;
    let private = keys::parse_private_pem(&text).with_context(|| format!("{}", key.display()))?;
    sign_with(&private, input, output)
}

/// Signs `input` with `private` into `output`; the report for humans.
pub fn sign_with(private: &RsaPrivateKey, input: &Path, output: &Path) -> Result<String> {
    let data = read(input)?;
    check_not_merged(&data).with_context(|| format!("{}", input.display()))?;
    let (signed_file, signed) = sign::sign(&data, private).map_err(|e| match e {
        SignError::Image(ImageError::AppDescMagic | ImageError::BlockMagic) => anyhow::anyhow!(
            "{}: no openebus firmware block (image built by older firmware?), cannot sign",
            input.display()
        ),
        SignError::Image(ImageError::Format(v)) => anyhow::anyhow!(
            "{}: openebus firmware block format {v} is not supported (need 2), cannot sign",
            input.display()
        ),
        SignError::Esp(EspError::Header | EspError::Truncated) => {
            anyhow::anyhow!("{}: not an ESP application image", input.display())
        }
        e => anyhow::anyhow!("{}: {e}", input.display()),
    })?;
    write_atomic(output, &signed_file, input)?;
    let mut s = String::new();
    writeln!(s, "block:  {}", signed.index)?;
    writeln!(s, "key id: {}", hex(&signed.key_id))?;
    write_metadata(&mut s, &Metadata::parse(&signed_file)?)?;
    Ok(s)
}

/// Publishes a signed image into an update server directory: the image as
/// `<board>/<channel>/openebus-<board>-<version>.bin` and `manifest.json`
/// next to it, both from the image's own metadata. Refuses an image without
/// a valid signature block (a server only offers signed images; the adapter
/// checks the keys). The image is written before the manifest, so the
/// manifest never points to a file that is not there. Returns the report.
pub fn publish(server_dir: &Path, image: &Path) -> Result<String> {
    use openebus_device::updates::{MANIFEST_FORMAT, Manifest, validate_channel};
    let data = read(image)?;
    check_not_merged(&data).with_context(|| format!("{}", image.display()))?;
    let name = image.display();
    let (_, problem) = app_of(&data).with_context(|| format!("{name}"))?;
    if let Some(p) = problem {
        bail!("{name}: {p}");
    }
    let meta = Metadata::parse(&data).map_err(|e| {
        anyhow::anyhow!("{name}: no usable openebus firmware block ({e}), cannot publish")
    })?;
    let (body, sector) = split(&data);
    let Some(sector) = sector else {
        bail!("{name}: image is not signed (sign it with `openebus image sign` first)");
    };
    let digest = digest_of(body);
    let blocks = parse_sector(sector);
    let valid = blocks
        .iter()
        .flatten()
        .filter(|b| verify_block_signature(b, &digest).is_ok())
        .count();
    if valid == 0 {
        bail!("{name}: no valid signature block, refusing to publish");
    }
    let secure_version = openebus_image::secure_version(&data)?;
    let safe = |s: &str| {
        !s.starts_with('.')
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !safe(meta.board) {
        bail!("{name}: board id {:?} is not usable in a path", meta.board);
    }
    if validate_channel(meta.channel).is_err() {
        bail!(
            "{name}: channel {:?} is not a valid update channel (1 to 15 characters of a-z, 0-9, -)",
            meta.channel
        );
    }
    let file = format!("openebus-{}-{}.bin", meta.board, meta.version);
    let manifest = Manifest {
        format: MANIFEST_FORMAT,
        board: meta.board.to_string(),
        channel: meta.channel.to_string(),
        version: meta.version.to_string(),
        build_time: meta.build_time,
        secure_version,
        commit: meta.commit.to_string(),
        dirty: meta.dirty(),
        size: u32::try_from(data.len()).context("image too large")?,
        crc32: openebus_image::sector::crc32(&data),
        file,
    };
    let mut json = serde_json::to_string_pretty(&manifest)?;
    json.push('\n');
    // what the adapter will parse: the manifest must pass its own checks
    Manifest::parse(json.as_bytes()).map_err(|e| anyhow::anyhow!("{name}: {}", e.message()))?;
    let dir = server_dir.join(&manifest.board).join(&manifest.channel);
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let image_path = dir.join(&manifest.file);
    write_atomic(&image_path, &data, image)?;
    let manifest_path = dir.join("manifest.json");
    write_atomic(&manifest_path, json.as_bytes(), image)?;
    // a web server must be able to read them, whatever the image's mode
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&image_path, &manifest_path] {
            fs::set_permissions(p, fs::Permissions::from_mode(0o644))?;
        }
    }
    let mut s = String::new();
    writeln!(
        s,
        "published {} {} ({}, {}) {} {}",
        manifest.board,
        manifest.version,
        manifest.channel,
        manifest.commit,
        if manifest.dirty { "built" } else { "committed" },
        utc(manifest.build_time)
    )?;
    writeln!(s, "signatures: {valid} valid block(s)")?;
    writeln!(s, "image:    {}", image_path.display())?;
    writeln!(s, "manifest: {}", manifest_path.display())?;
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
    // the image time is the commit time, or the build time of a dirty build
    let label = if m.dirty() {
        "built:     "
    } else {
        "committed: "
    };
    writeln!(s, "{label}{} ({})", utc(m.build_time), m.build_time)?;
    Ok(())
}

/// NUL-terminated text field of the app descriptor.
fn c_str(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

/// ESP-IDF app descriptor (`esp_app_desc_t`) at 0x20: secure version, version,
/// project name, build date and time, IDF version.
fn write_app_descriptor(s: &mut String, app: &[u8]) -> Result<()> {
    let d = &app[APP_DESC_OFFSET..];
    if d.len() < 128 || d[..4] != APP_DESC_MAGIC.to_le_bytes() {
        writeln!(s, "app descriptor: none (no magic at 0x20)")?;
        return Ok(());
    }
    let secure = u32::from_le_bytes(d[4..8].try_into().unwrap());
    writeln!(s, "app descriptor:")?;
    writeln!(s, "  secure version: {secure}")?;
    writeln!(s, "  version:        {}", c_str(&d[16..48]))?;
    writeln!(s, "  project name:   {}", c_str(&d[48..80]))?;
    writeln!(
        s,
        "  built:          {} {}",
        c_str(&d[96..112]),
        c_str(&d[80..96])
    )?;
    writeln!(s, "  idf version:    {}", c_str(&d[112..144.min(d.len())]))?;
    Ok(())
}

/// The application image in `data`: `(ESP image, structure problem)`.
/// Merged full-flash images are refused with an explanation.
fn app_of(data: &[u8]) -> Result<(EspImage, Option<EspError>)> {
    check_not_merged(data)?;
    // the signature sector is not part of the ESP image
    let body = split(data).0;
    let img =
        EspImage::parse(body).map_err(|e| anyhow::anyhow!("not an ESP application image ({e})"))?;
    Ok((img, EspImage::validate(body).err()))
}

fn write_esp(s: &mut String, img: &EspImage, problem: Option<EspError>) -> Result<()> {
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
    if let Some(p @ EspError::Trailing) = problem {
        writeln!(s, "problem:    {p}")?;
    }
    Ok(())
}

/// Whether the error means "this image has no openebus block".
fn no_block(e: ImageError) -> bool {
    matches!(e, ImageError::AppDescMagic | ImageError::BlockMagic)
}

/// The signed data and the signature sector of `data`. Without a sector
/// (the file is not 4096-aligned, or does not end in a block) the whole file
/// is data.
fn split(data: &[u8]) -> (&[u8], Option<&[u8; SECTOR_SIZE]>) {
    match sign::split_signed(data) {
        Some((d, s)) => (d, Some(s)),
        None => (data, None),
    }
}

fn digest_of(data: &[u8]) -> [u8; 32] {
    let mut d = Digest::new();
    d.update(data);
    d.finalize()
}

/// What a block says, by its own key: valid, or why not.
fn block_state(block: &SigBlock<'_>, digest: &[u8; 32]) -> String {
    match verify_block_signature(block, digest) {
        Ok(()) => "valid".to_string(),
        Err(e) => format!("BAD ({e})"),
    }
}

pub fn show_report(data: &[u8], known: &[TrustedKey]) -> Result<String> {
    let (img, problem) = app_of(data)?;
    let mut s = String::new();
    write_esp(&mut s, &img, problem)?;
    let (body, sector) = split(data);
    writeln!(s)?;
    write_app_descriptor(&mut s, data)?;
    writeln!(s)?;
    match Metadata::parse(data) {
        Ok(m) => write_metadata(&mut s, &m)?,
        Err(e) if no_block(e) => writeln!(
            s,
            "no openebus firmware block: image was not built for openebus (or by an older firmware); it carries no metadata and cannot be signed with this tool"
        )?,
        Err(ImageError::Format(v)) => writeln!(
            s,
            "openebus firmware block has format {v}, not supported (need 2)"
        )?,
        Err(e) => bail!("invalid openebus firmware block: {e}"),
    }
    writeln!(s)?;
    let Some(sector) = sector else {
        writeln!(s, "signature sector: none (image is not signed)")?;
        return Ok(s);
    };
    let digest = digest_of(body);
    writeln!(
        s,
        "signature sector at 0x{:x}, image digest {}",
        body.len(),
        hex(&digest)
    )?;
    let blocks = parse_sector(sector);
    for (i, b) in blocks.iter().enumerate() {
        match b {
            None => writeln!(s, "  block {i}: empty")?,
            Some(b) => {
                let id = b.key_id();
                let name = known
                    .iter()
                    .find(|k| k.id == id)
                    .map_or(String::new(), |k| format!(" ({})", k.name));
                writeln!(
                    s,
                    "  block {i}: key id {}{name}: {}",
                    hex(&id),
                    block_state(b, &digest)
                )?;
            }
        }
    }
    Ok(s)
}

/// Checks `data` against the trusted keys. Returns the report and whether
/// at least one block is a valid signature by a trusted key. A malformed
/// image is an error.
pub fn verify_report(data: &[u8], trusted: &[TrustedKey]) -> Result<(String, bool)> {
    let (img, problem) = app_of(data)?;
    if let Some(p) = problem {
        bail!("{p}");
    }
    let mut s = String::new();
    write_esp(&mut s, &img, None)?;
    match Metadata::parse(data) {
        Ok(m) => writeln!(
            s,
            "image:      {} {} ({}, {})",
            m.board, m.version, m.channel, m.commit
        )?,
        Err(e) if no_block(e) => writeln!(s, "image:      no openebus firmware block")?,
        Err(e) => bail!("invalid openebus firmware block: {e}"),
    }
    let (body, sector) = split(data);
    let Some(sector) = sector else {
        writeln!(s, "no signatures")?;
        writeln!(s, "result:     FAILED, image is not signed")?;
        return Ok((s, false));
    };
    let digest = digest_of(body);
    let ids: Vec<[u8; 32]> = trusted.iter().map(|k| k.id).collect();
    let report = verify_sector(&digest, sector, &ids);
    let blocks = parse_sector(sector);
    for i in 0..BLOCK_COUNT {
        let status = match (report.blocks[i], &blocks[i]) {
            (BlockStatus::Empty, _) | (_, None) => {
                writeln!(s, "block {i}: empty")?;
                continue;
            }
            (BlockStatus::Valid(k), _) => format!("valid, key {}", trusted[k].name),
            (BlockStatus::Bad(k), Some(b)) => format!(
                "INVALID signature (key {}): {}",
                trusted[k].name,
                block_state(b, &digest)
            ),
            (BlockStatus::Untrusted, Some(b)) => {
                format!("key not trusted (signature {})", block_state(b, &digest))
            }
        };
        let id = blocks[i].as_ref().map(|b| b.key_id()).unwrap_or_default();
        writeln!(s, "block {i}: key id {}: {status}", hex(&id))?;
    }
    let ok = report.signed_by().next().is_some();
    writeln!(
        s,
        "result:     {}",
        if ok {
            "OK, signed by a trusted key"
        } else {
            "FAILED, no valid signature by a trusted key"
        }
    )?;
    Ok((s, ok))
}

#[cfg(test)]
mod tests;
