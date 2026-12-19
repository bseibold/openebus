fn main() {
    log_level_warning();
    version_info();
    trusted_keys();
    web_interface();
    linker_be_nice();
    // make sure linkall.x is the last linker script (otherwise might cause problems with flip-link)
    println!("cargo:rustc-link-arg=-Tlinkall.x");
}

/// Release builds compile out debug and trace lines (`log` feature
/// `release_max_level_info`), so `ESP_LOG=debug` needs debug assertions
/// (profile `release-debug-log`).
fn log_level_warning() {
    println!("cargo:rerun-if-env-changed=ESP_LOG");
    let level = std::env::var("ESP_LOG").unwrap_or_default().to_lowercase();
    let debug_assertions = std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some();
    if matches!(level.as_str(), "debug" | "trace") && !debug_assertions {
        println!(
            "cargo:warning=ESP_LOG={level}, but release builds only contain info and above: build with --profile release-debug-log"
        );
    }
}

fn linker_be_nice() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() > 1 {
        let kind = &args[1];
        let what = &args[2];

        match kind.as_str() {
            "undefined-symbol" => match what.as_str() {
                what if what.starts_with("_defmt_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `defmt` not found - make sure `defmt.x` is added as a linker script and you have included `use defmt_rtt as _;`"
                    );
                    eprintln!();
                }
                "_stack_start" => {
                    eprintln!();
                    eprintln!("💡 Is the linker script `linkall.x` missing?");
                    eprintln!();
                }
                what if what.starts_with("esp_rtos_") => {
                    eprintln!();
                    eprintln!(
                        "💡 `esp-radio` has no scheduler enabled. Make sure you have initialized `esp-rtos` or provided an external scheduler."
                    );
                    eprintln!();
                }
                "embedded_test_linker_file_not_added_to_rustflags" => {
                    eprintln!();
                    eprintln!(
                        "💡 `embedded-test` not found - make sure `embedded-test.x` is added as a linker script for tests"
                    );
                    eprintln!();
                }
                "free"
                | "malloc"
                | "calloc"
                | "get_free_internal_heap_size"
                | "malloc_internal"
                | "realloc_internal"
                | "calloc_internal"
                | "free_internal" => {
                    eprintln!();
                    eprintln!(
                        "💡 Did you forget the `esp-alloc` dependency or didn't enable the `compat` feature on it?"
                    );
                    eprintln!();
                }
                _ => (),
            },
            // we don't have anything helpful for "missing-lib" yet
            _ => {
                std::process::exit(1);
            }
        }

        std::process::exit(0);
    }

    println!(
        "cargo:rustc-link-arg=--error-handling-script={}",
        std::env::current_exe().unwrap().display()
    );
}

/// Version, git commit and build ID for the firmware (`OPENEBUS_VERSION`,
/// `OPENEBUS_COMMIT`, `OPENEBUS_BUILD`, ...).
fn version_info() {
    use std::process::Command;
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    // The image time orders the images for updates and identifies the image
    // in a rollback record. Two kinds, marked by the dirty flag:
    // - from a clean commit: the commit time, so the same source gives the
    //   same image (reproducible builds);
    // - with uncommitted changes (or no commit known): the build time, the
    //   current time, so each build differs. Marked dirty.
    // A build from a source archive without `.git` (tools/repro-build.sh)
    // gives the commit and its time as OPENEBUS_COMMIT and
    // OPENEBUS_COMMIT_TIME.
    println!("cargo:rerun-if-env-changed=OPENEBUS_COMMIT");
    println!("cargo:rerun-if-env-changed=OPENEBUS_COMMIT_TIME");
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let from_git = || {
        let hash = git(&["rev-parse", "--short=8", "HEAD"])?;
        let clean =
            git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| s.is_empty());
        let time = git(&["log", "-1", "--format=%ct", "HEAD"]).and_then(|t| t.parse().ok());
        Some((hash, clean.then_some(time).flatten()))
    };
    let (commit, commit_time) = match env("OPENEBUS_COMMIT") {
        Some(commit) => {
            let time = env("OPENEBUS_COMMIT_TIME").map(|t| {
                t.parse::<u64>()
                    .unwrap_or_else(|_| panic!("OPENEBUS_COMMIT_TIME {t:?}: not Unix seconds"))
            });
            (commit, time)
        }
        None => from_git().unwrap_or_else(|| (String::from("unknown"), None)),
    };
    let (commit, secs) = match commit_time {
        Some(time) => (commit, time),
        None => (
            if commit.ends_with("-dirty") {
                commit
            } else {
                format!("{commit}-dirty")
            },
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        ),
    };
    let dirty = commit.ends_with("-dirty");
    // The version, as `git describe` (tags `v<version>`): `0.2.0` on the
    // commit tagged `v0.2.0`, `0.2.0-5-g34cad8f3` five commits after it,
    // `<Cargo version>-g34cad8f3` before the first tag; `-dirty` appended
    // for uncommitted changes. Without `.git` (tools/repro-build.sh) the
    // description of the commit comes as OPENEBUS_DESCRIBE (empty: no tag).
    println!("cargo:rerun-if-env-changed=OPENEBUS_DESCRIBE");
    let describe = match env("OPENEBUS_COMMIT") {
        Some(_) => env("OPENEBUS_DESCRIBE"),
        None => git(&[
            "describe",
            "--tags",
            "--match",
            "v[0-9]*",
            "--abbrev=8",
            "--long",
            "HEAD",
        ]),
    };
    let cargo_version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let hash = commit.trim_end_matches("-dirty");
    let version = version_string(describe.as_deref(), &cargo_version, hash, dirty);
    // the image block has 32 bytes for it, NUL-terminated
    assert!(
        version.len() < 32,
        "version {version:?} is longer than 31 bytes (the image block's field)"
    );
    println!("cargo:rustc-env=OPENEBUS_VERSION={version}");
    let label = if dirty { "built" } else { "committed" };
    // the commit is only repeated when the version does not contain it
    let full = if version.contains(hash) {
        format!("{version} ({label} {})", build_id(secs))
    } else {
        format!("{version} ({commit}, {label} {})", build_id(secs))
    };
    println!("cargo:rustc-env=OPENEBUS_FULL_VERSION={full}");
    println!("cargo:rustc-env=OPENEBUS_COMMIT={commit}");
    println!("cargo:rustc-env=OPENEBUS_DIRTY={}", u8::from(dirty));
    println!("cargo:rustc-env=OPENEBUS_BUILD_TIME={secs}");
    // what OPENEBUS_BUILD_TIME is: `commit` (commit time) or `build`
    let kind = if dirty { "build" } else { "commit" };
    println!("cargo:rustc-env=OPENEBUS_TIME_KIND={kind}");
    println!("cargo:rustc-env=OPENEBUS_TIME_LABEL={label}");
    println!("cargo:rerun-if-env-changed=OPENEBUS_CHANNEL");
    let channel = std::env::var("OPENEBUS_CHANNEL").unwrap_or_else(|_| "dev".into());
    println!("cargo:rustc-env=OPENEBUS_CHANNEL={channel}");
    println!("cargo:rustc-env=OPENEBUS_BUILD={}", build_id(secs));
    update_settings();
    // a path that never exists: run again on every build, so commit, dirty
    // state and build ID are always current
    println!("cargo:rerun-if-changed=.always-rebuild-version-info");
}

/// The version from a `git describe --long` output (`v0.2.0-5-g34cad8f3`),
/// see `version_info`.
fn version_string(describe: Option<&str>, cargo: &str, hash: &str, dirty: bool) -> String {
    let parsed = describe.and_then(|d| {
        let mut parts = d.rsplitn(3, '-');
        let (_g, n, tag) = (parts.next()?, parts.next()?, parts.next()?);
        Some((tag.strip_prefix('v')?.to_string(), n.parse::<u32>().ok()?))
    });
    let is_hash = !hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit());
    let mut version = match parsed {
        Some((tag, 0)) => {
            if tag != cargo {
                println!("cargo:warning=tag v{tag} does not match the Cargo version {cargo}");
            }
            tag
        }
        Some((tag, n)) => format!("{tag}-{n}-g{hash}"),
        None if is_hash => format!("{cargo}-g{hash}"),
        None => cargo.to_string(),
    };
    if dirty {
        version.push_str("-dirty");
    }
    version
}

/// `YYYYMMDD-HHMMSS` (UTC) of a Unix time.
fn build_id(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}

/// Embeds the built web interface (`../firmware-ui/dist`), gzipped: writes
/// `$OUT_DIR/ui_files.rs` with one entry per file. Without a build (no Node
/// at hand), a short page says how to build it.
fn web_interface() {
    use std::io::Write;
    use std::path::{Path, PathBuf};

    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let dist = Path::new("../firmware-ui/dist");
    build_ui(Path::new("../firmware-ui"));

    fn walk(dir: &Path, base: &Path, files: &mut Vec<(String, PathBuf)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, files);
            } else if let Ok(rel) = path.strip_prefix(base) {
                files.push((rel.to_string_lossy().replace('\\', "/"), path));
            }
        }
    }
    let mut files = Vec::new();
    walk(dist, dist, &mut files);
    files.sort();

    let content_type = |name: &str| match name.rsplit('.').next() {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("json") => "application/json",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };

    let mut table = String::new();
    let ui_dir = out.join("ui");
    let _ = std::fs::remove_dir_all(&ui_dir);
    std::fs::create_dir_all(&ui_dir).unwrap();
    if files.iter().any(|(name, _)| name == "index.html") {
        for (i, (name, path)) in files.iter().enumerate() {
            let data = std::fs::read(path).unwrap();
            let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
            gz.write_all(&data).unwrap();
            let gz = gz.finish().unwrap();
            let (bytes, gzip) = if gz.len() < data.len() {
                (gz, true)
            } else {
                (data, false)
            };
            let stored = ui_dir.join(format!("{i}.bin"));
            std::fs::write(&stored, bytes).unwrap();
            table += &format!(
                "    ({name:?}, File {{ content_type: {:?}, gzip: {gzip}, data: include_bytes!({:?}) }}),\n",
                content_type(name),
                stored.display().to_string()
            );
        }
    } else {
        println!(
            "cargo:warning=web interface not built (firmware-ui/dist missing): embedding a notice page"
        );
        let page = "<!doctype html><meta charset=utf-8><title>openebus</title><body style=\"font-family:sans-serif\"><h1>openebus</h1><p>The web interface was not built into this firmware. Build it with <code>npm ci &amp;&amp; npm run build</code> in <code>firmware-ui/</code>, then build the firmware again.</p><p>Status: <a href=\"/status\">/status</a></p>";
        let stored = ui_dir.join("notice.html");
        std::fs::write(&stored, page).unwrap();
        table += &format!(
            "    (\"index.html\", File {{ content_type: \"text/html; charset=utf-8\", gzip: false, data: include_bytes!({:?}) }}),\n",
            stored.display().to_string()
        );
    }
    std::fs::write(
        out.join("ui_files.rs"),
        format!("pub static FILES: &[(&str, File)] = &[\n{table}];\n"),
    )
    .unwrap();
}

/// Builds the web interface with npm when its sources are newer than its
/// build (`npm ci` first if `node_modules` is missing). Without npm, or with
/// `OPENEBUS_SKIP_UI` set, the existing build (or a notice page) is used.
fn build_ui(ui: &std::path::Path) {
    use std::path::Path;
    use std::process::Command;
    use std::time::SystemTime;

    println!("cargo:rerun-if-env-changed=OPENEBUS_SKIP_UI");
    if std::env::var_os("OPENEBUS_SKIP_UI").is_some() || !ui.join("package.json").exists() {
        return;
    }
    fn newest(path: &Path) -> Option<SystemTime> {
        let meta = std::fs::metadata(path).ok()?;
        if !meta.is_dir() {
            return meta.modified().ok();
        }
        std::fs::read_dir(path)
            .ok()?
            .flatten()
            .filter_map(|e| newest(&e.path()))
            .max()
    }
    let sources = [
        "src",
        "index.html",
        "package.json",
        "package-lock.json",
        "vite.config.ts",
        "svelte.config.js",
        "tsconfig.json",
    ];
    let source_time = sources.iter().filter_map(|s| newest(&ui.join(s))).max();
    let built_time = newest(&ui.join("dist/index.html"));
    if matches!((source_time, built_time), (Some(s), Some(b)) if b >= s) {
        return;
    }
    let npm = |args: &[&str]| {
        Command::new("npm")
            .args(args)
            .current_dir(ui)
            .status()
            .map(|s| s.success())
    };
    match npm(&["--version"]) {
        Ok(true) => {}
        _ => {
            println!(
                "cargo:warning=npm not found: using the existing web interface build (if any)"
            );
            return;
        }
    }
    if !ui.join("node_modules").exists()
        && npm(&["ci", "--no-audit", "--no-fund"]).ok() != Some(true)
    {
        panic!("npm ci failed in {}", ui.display());
    }
    if npm(&["run", "build"]).ok() != Some(true) {
        panic!("npm run build failed in {}", ui.display());
    }
}

/// Trusted firmware signing keys: writes `$OUT_DIR/trusted_keys.rs` with
/// `TRUSTED_KEYS` (key ids: SHA-256 of the Secure Boot V2 key material, equal
/// to `espsecure.py digest_sbv2_public_key`) and `TRUSTED_KEY_NAMES`.
/// `OPENEBUS_TRUSTED_KEYS` is a comma-separated list of key names in `keys/`
/// or absolute paths to `<name>.pub.pem` files elsewhere (default: all
/// `*.pub.pem` in `keys/`, sorted). At most eight keys (an image carries at
/// most three signatures, but a firmware may trust more keys than that: one
/// valid signature by any of them is enough), each an RSA-3072 public key
/// with e = 65537.
fn trusted_keys() {
    write_keys(
        "OPENEBUS_TRUSTED_KEYS",
        "keys",
        "firmware",
        "trusted_keys.rs",
        ("TRUSTED_KEYS", "TRUSTED_KEY_NAMES"),
    );
    // device definitions have keys of their own (docs/definitions.md): a
    // definitions key cannot sign firmware, a firmware key no definitions
    write_keys(
        "OPENEBUS_DEFINITIONS_KEYS",
        "keys/definitions",
        "definitions",
        "definitions_keys.rs",
        ("DEFINITIONS_KEYS", "DEFINITIONS_KEY_NAMES"),
    );
}

/// Embeds the public keys named in `$env` (names in `dir`, or absolute
/// paths of `<name>.pub.pem` files), by default every key in `dir`, as the
/// statics `consts` in `$OUT_DIR/<file>`.
fn write_keys(env: &str, dir: &str, what: &str, file: &str, consts: (&str, &str)) {
    use std::path::{Path, PathBuf};

    // with the owner key slots (openebus_device::ownerkeys::SLOTS) within the
    // 32 keys a signature status can name (openebus_device::selfcheck::SignedBy)
    const MAX_KEYS: usize = 8;
    println!("cargo:rerun-if-env-changed={env}");
    println!("cargo:rerun-if-changed={dir}");
    let dir = Path::new(dir);
    let names: Vec<String> = match std::env::var(env) {
        Ok(list) => list
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(String::from)
            .collect(),
        Err(_) => {
            let mut names: Vec<String> = std::fs::read_dir(dir)
                .unwrap_or_else(|e| panic!("cannot read firmware/{}: {e}", dir.display()))
                .flatten()
                .filter_map(|e| {
                    let file = e.file_name().into_string().ok()?;
                    file.strip_suffix(".pub.pem").map(String::from)
                })
                .collect();
            names.sort();
            names
        }
    };
    if names.is_empty() {
        panic!(
            "no trusted {what} keys: put <name>.pub.pem files into firmware/{}/ or set {env}=name1,name2",
            dir.display()
        );
    }
    if names.len() > MAX_KEYS {
        panic!(
            "{} trusted {what} keys ({}), at most {MAX_KEYS} are supported",
            names.len(),
            names.join(", ")
        );
    }
    let mut keys = String::new();
    let mut name_list = String::new();
    // an entry is a key name in keys/ or a path to a <name>.pub.pem file
    let entries: Vec<(String, PathBuf)> = names
        .iter()
        .map(|entry| {
            if entry.contains(['/', '\\']) || entry.ends_with(".pem") {
                let path = PathBuf::from(entry);
                let file = path.file_name().and_then(|f| f.to_str()).unwrap_or("");
                let Some(name) = file.strip_suffix(".pub.pem") else {
                    panic!("trusted key file {entry:?} must be named <name>.pub.pem");
                };
                if path.is_relative() {
                    panic!("trusted key file {entry:?}: give an absolute path");
                }
                (name.to_string(), path)
            } else {
                (entry.clone(), dir.join(format!("{entry}.pub.pem")))
            }
        })
        .collect();
    for (i, (name, path)) in entries.iter().enumerate() {
        if name.is_empty() || name.contains('.') {
            panic!("invalid trusted key name {name:?} in {env}");
        }
        if entries[..i].iter().any(|(n, _)| n == name) {
            panic!("trusted key {name:?} listed twice");
        }
        println!("cargo:rerun-if-changed={}", path.display());
        let text = std::fs::read_to_string(path).unwrap_or_else(|e| {
            panic!("trusted key {name:?}: cannot read {}: {e}", path.display())
        });
        let key = openebus_image::keys::parse_public_pem(&text).unwrap_or_else(|e| {
            panic!(
                "trusted key {name:?}: {}: {e} (need an RSA-3072 public key, e = 65537)",
                path.display()
            )
        });
        let id = openebus_image::keys::key_id(&key)
            .unwrap_or_else(|e| panic!("trusted key {name:?}: {}: {e}", path.display()));
        keys += &format!("    {id:?},\n");
        name_list += &format!("    {name:?},\n");
    }
    let n = names.len();
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let (ids, id_names) = consts;
    std::fs::write(
        out.join(file),
        format!(
            "/// Key ids (SHA-256 of the Secure Boot V2 key material) whose signatures this firmware accepts for {what}.\npub static {ids}: [[u8; 32]; {n}] = [\n{keys}];\n/// Names of [`{ids}`] (the key file names), in the same order.\npub static {id_names}: [&str; {n}] = [\n{name_list}];\n"
        ),
    )
    .unwrap();
}

/// Compile-time defaults of the automatic updates (`docs/updates.md`):
/// `OPENEBUS_UPDATE_SERVER` (default server URL, the project's GitHub Pages;
/// set it empty for none),
/// `OPENEBUS_UPDATE_FIRST_CHECK_SECS` (first check after boot, default 300)
/// and `OPENEBUS_UPDATE_HOUR_SECS` (length of the "hour" of `interval_h` in
/// seconds, default 3600; smaller values only for testing).
fn update_settings() {
    for (name, default) in [
        // the project's update server (GitHub Pages, .github/workflows/pages.yml)
        (
            "OPENEBUS_UPDATE_SERVER",
            "https://bseibold.github.io/openebus/updates",
        ),
        ("OPENEBUS_UPDATE_FIRST_CHECK_SECS", "300"),
        ("OPENEBUS_UPDATE_HOUR_SECS", "3600"),
    ] {
        println!("cargo:rerun-if-env-changed={name}");
        let value = std::env::var(name).unwrap_or_else(|_| default.into());
        if name != "OPENEBUS_UPDATE_SERVER" {
            value
                .parse::<u64>()
                .unwrap_or_else(|_| panic!("{name} must be a number of seconds"));
        } else if !value.is_empty() {
            // same check as the firmware's settings
            assert!(
                value.starts_with("http://") || value.starts_with("https://"),
                "{name} must be an http:// or https:// URL"
            );
        }
        println!("cargo:rustc-env={name}={value}");
    }
}
