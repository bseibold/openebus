use super::*;
use openebus_image::{APP_DESC_MAGIC, BLOCK_OFFSET, Block, SLOTS_END};

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Minimal unsigned ESP image with app descriptor and firmware block.
fn image(with_block: bool) -> Vec<u8> {
    let mut v = vec![0xe9, 1, 2, 0x2f];
    put32(&mut v, 0x4200_0000);
    v.extend_from_slice(&[0; 8]);
    v[12..14].copy_from_slice(&5u16.to_le_bytes());
    v.resize(24, 0);
    v[23] = 1;
    let seg0 = 0x2c0 - 0x20 + 500;
    put32(&mut v, 0x3c00_0020);
    put32(&mut v, seg0 as u32);
    let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
    data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    if with_block {
        let b = Block::new("ebus-v5", "1.2.3", "dev", "5b6ef7f0", 5, 0, 1_700_000_000);
        data[BLOCK_OFFSET - 0x20..SLOTS_END - 0x20].copy_from_slice(b.as_bytes());
    } else {
        data[BLOCK_OFFSET - 0x20..SLOTS_END - 0x20].fill(0xaa);
    }
    v.extend_from_slice(&data);
    let pos = v.len();
    v.resize((pos | 15) + 1 + 32, 0);
    EspImage::parse(&v).unwrap().fix(&mut v);
    v
}

fn keypair(dir: &Path, name: &str) -> (PathBuf, TrustedKey) {
    keygen(name, dir).unwrap();
    let key = load_key_file(&dir.join(format!("{name}.pub"))).unwrap();
    (
        dir.join(format!("{name}.key")),
        TrustedKey {
            name: name.into(),
            key,
        },
    )
}

#[test]
fn keygen_files_and_no_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let id = keygen("a", dir.path()).unwrap();
    let secret = load_key_file(&dir.path().join("a.key")).unwrap();
    let public = load_key_file(&dir.path().join("a.pub")).unwrap();
    assert_eq!(keys::public_key(&secret), public);
    assert_eq!(key_id(&public), id);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir.path().join("a.key"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let err = keygen("a", dir.path()).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    // one existing file blocks both
    fs::remove_file(dir.path().join("a.key")).unwrap();
    assert!(keygen("a", dir.path()).is_err());
    assert!(!dir.path().join("a.key").exists());
    assert!(keygen("../x", dir.path()).is_err());
}

#[test]
fn keys_dir_loading() {
    let dir = tempfile::tempdir().unwrap();
    let (_, b) = keypair(dir.path(), "b");
    let (_, a) = keypair(dir.path(), "a");
    fs::write(dir.path().join("notes.txt"), "x").unwrap();
    assert_eq!(load_keys_dir(dir.path()).unwrap(), vec![a.clone(), b]);
    fs::write(dir.path().join("bad.pub"), "zz").unwrap();
    let err = format!("{:#}", load_keys_dir(dir.path()).unwrap_err());
    assert!(err.contains("bad.pub"), "{err}");
    // explicit --trust files
    let t = trusted_keys(&[dir.path().join("a.pub")], None).unwrap();
    assert_eq!(t, vec![a]);
}

#[test]
fn default_dir_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing");
    let present = dir.path().to_path_buf();
    assert_eq!(
        pick_default_dir(&[missing.clone(), present.clone()]),
        Some(&present)
    );
    assert_eq!(pick_default_dir(&[missing]), None);
}

#[test]
fn sign_verify_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = keypair(dir.path(), "a");
    let (kb, tb) = keypair(dir.path(), "b");
    let path = dir.path().join("app.bin");
    fs::write(&path, image(true)).unwrap();

    let before = fs::read(&path).unwrap();
    let (report, ok) = verify_report(&before, std::slice::from_ref(&ta)).unwrap();
    assert!(!ok && report.contains("no signatures"), "{report}");

    let r = sign_file(&ka, &path, &path).unwrap();
    assert!(r.contains("slot:   0") && r.contains("ebus-v5"), "{r}");
    let signed = fs::read(&path).unwrap();
    let (report, ok) = verify_report(&signed, std::slice::from_ref(&ta)).unwrap();
    assert!(ok && report.contains("key file a"), "{report}");
    // no leftover temp files
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5);

    // untrusted key
    let (report, ok) = verify_report(&signed, std::slice::from_ref(&tb)).unwrap();
    assert!(!ok && report.contains("unknown key"), "{report}");

    // co-sign into another file; in place file unchanged
    let out = dir.path().join("out.bin");
    let r = sign_file(&kb, &path, &out).unwrap();
    assert!(r.contains("slot:   1"), "{r}");
    assert_eq!(fs::read(&path).unwrap(), signed);
    let both = fs::read(&out).unwrap();
    let (report, ok) = verify_report(&both, &[ta.clone(), tb]).unwrap();
    assert!(
        ok && report.matches("valid, key file").count() == 2,
        "{report}"
    );

    // same key again refused
    assert!(sign_file(&ka, &out, &out).is_err());

    // tampered signed image: invalid
    let mut bad = signed.clone();
    bad[0x400] ^= 1;
    EspImage::parse(&bad).unwrap().fix(&mut bad);
    let (report, ok) = verify_report(&bad, std::slice::from_ref(&ta)).unwrap();
    assert!(!ok && report.contains("INVALID"), "{report}");

    // broken checksum is an error
    let mut bad = signed.clone();
    bad[0x400] ^= 1;
    assert!(verify_report(&bad, &[ta]).is_err());
}

#[test]
fn merged_image() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = keypair(dir.path(), "a");
    let mut flash = vec![0xff; 0x10000];
    flash[..4].copy_from_slice(&[0xe9, 0, 0, 0]);
    flash.extend(image(true));
    let path = dir.path().join("full.bin");
    fs::write(&path, &flash).unwrap();
    let r = sign_file(&ka, &path, &path).unwrap();
    assert!(r.contains("0x10000"), "{r}");
    let signed = fs::read(&path).unwrap();
    assert_eq!(signed[..0x10000], flash[..0x10000]);
    let (_, ok) = verify_report(&signed, &[ta]).unwrap();
    assert!(ok);
    assert!(show_report(&signed).unwrap().contains("0x10000"));
}

#[test]
fn image_without_block() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = keypair(dir.path(), "a");
    let data = image(false);
    let shown = show_report(&data).unwrap();
    assert!(shown.contains("no openebus firmware block"), "{shown}");
    assert!(shown.contains("checksum:   ok"), "{shown}");
    assert!(verify_report(&data, &[ta]).is_err());
    let path = dir.path().join("old.bin");
    fs::write(&path, &data).unwrap();
    let err = sign_file(&ka, &path, &path).unwrap_err().to_string();
    assert!(err.contains("no openebus firmware block"), "{err}");
    assert_eq!(fs::read(&path).unwrap(), data);
    // garbage
    assert!(show_report(&[1, 2, 3]).is_err());
}

#[test]
fn show_signed() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, _) = keypair(dir.path(), "a");
    let path = dir.path().join("app.bin");
    fs::write(&path, image(true)).unwrap();
    sign_file(&ka, &path, &path).unwrap();
    let s = show_report(&fs::read(&path).unwrap()).unwrap();
    assert!(s.contains("2023-11-14 22:13:20 UTC (1700000000)"), "{s}");
    assert!(
        s.contains("version:    1.2.3") && s.contains("dirty:      no"),
        "{s}"
    );
    assert!(s.contains("0: key id") && s.contains("1: empty"), "{s}");
    assert!(s.contains("sha-256:    ok"), "{s}");
}

#[test]
fn utc_format() {
    assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
    assert_eq!(utc(951_782_400 + 86399), "2000-02-29 23:59:59 UTC");
}
