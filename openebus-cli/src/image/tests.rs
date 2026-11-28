use super::*;
use openebus_image::{BLOCK_OFFSET, Block, HEADER_LEN, keys};

const KEY_A: &str = include_str!("../../../openebus-image/tests/fixtures/keys/a.pem");
const KEY_B: &str = include_str!("../../../openebus-image/tests/fixtures/keys/b.pem");

fn put32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

/// Minimal unsigned ESP image with app descriptor and (optionally) metadata block.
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
    data[..4].copy_from_slice(&0xabcd_5432u32.to_le_bytes());
    data[4..8].copy_from_slice(&9u32.to_le_bytes()); // secure version
    data[16..21].copy_from_slice(b"1.2.3");
    data[21] = 0;
    data[48..56].copy_from_slice(b"openebus");
    data[56] = 0;
    if with_block {
        let b = Block::new("ebus-v5", "1.2.3", "dev", "5b6ef7f0", 5, 0, 1_700_000_000);
        data[BLOCK_OFFSET - 0x20..HEADER_LEN - 0x20].copy_from_slice(b.as_bytes());
    } else {
        data[BLOCK_OFFSET - 0x20..HEADER_LEN - 0x20].fill(0xaa);
    }
    v.extend_from_slice(&data);
    let pos = v.len();
    v.resize((pos | 15) + 1 + 32, 0);
    EspImage::parse(&v).unwrap().fix(&mut v);
    v
}

/// Writes a key file into `dir`; returns (private path, trusted key).
fn key_file(dir: &Path, name: &str, pem: &str) -> (PathBuf, TrustedKey) {
    let private = dir.join(format!("{name}.pem"));
    fs::write(&private, pem).unwrap();
    let public = dir.join(format!("{name}.pub.pem"));
    let key = keys::parse_public_pem(pem).unwrap();
    fs::write(&public, keys::public_pem(&key)).unwrap();
    (private, trusted_key(&public).unwrap())
}

#[test]
fn keygen_files_and_no_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let id = keygen("a", dir.path()).unwrap();
    let private = fs::read_to_string(dir.path().join("a.pem")).unwrap();
    assert!(private.starts_with("-----BEGIN RSA PRIVATE KEY-----\n"));
    let public = fs::read_to_string(dir.path().join("a.pub.pem")).unwrap();
    assert!(public.starts_with("-----BEGIN PUBLIC KEY-----\n"));
    assert_eq!(key_id_of_file(&dir.path().join("a.pem")).unwrap(), id);
    assert_eq!(key_id_of_file(&dir.path().join("a.pub.pem")).unwrap(), id);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir.path().join("a.pem"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let err = keygen("a", dir.path()).unwrap_err().to_string();
    assert!(err.contains("already exists"), "{err}");
    // one existing file blocks both
    fs::remove_file(dir.path().join("a.pem")).unwrap();
    assert!(keygen("a", dir.path()).is_err());
    assert!(!dir.path().join("a.pem").exists());
    assert!(keygen("../x", dir.path()).is_err());
}

#[test]
fn keys_dir_loading_and_names() {
    let dir = tempfile::tempdir().unwrap();
    let (_, b) = key_file(dir.path(), "b", KEY_B);
    let (_, a) = key_file(dir.path(), "a", KEY_A);
    assert_eq!((a.name.as_str(), b.name.as_str()), ("a", "b"));
    fs::write(dir.path().join("notes.txt"), "x").unwrap();
    // private keys are not picked up from a key directory
    assert_eq!(load_keys_dir(dir.path()).unwrap(), vec![a.clone(), b]);
    fs::write(dir.path().join("bad.pub.pem"), "zz").unwrap();
    let err = format!("{:#}", load_keys_dir(dir.path()).unwrap_err());
    assert!(err.contains("bad.pub.pem"), "{err}");
    // explicit --trust files: public, or private
    let t = trusted_keys(&[dir.path().join("a.pub.pem")], None).unwrap();
    assert_eq!(t, vec![a.clone()]);
    let t = trusted_keys(&[dir.path().join("a.pem")], None).unwrap();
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
fn repository_keys_load() {
    // the official test key of the repository: private and public half agree
    let keys_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../firmware/keys");
    let trusted = load_keys_dir(&keys_dir).unwrap();
    assert!(trusted.iter().any(|k| k.name == "test"), "{trusted:?}");
    let test = trusted.iter().find(|k| k.name == "test").unwrap();
    assert_eq!(key_id_of_file(&keys_dir.join("test.pem")).unwrap(), test.id);
}

#[test]
fn sign_verify_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = key_file(dir.path(), "a", KEY_A);
    let (kb, tb) = key_file(dir.path(), "b", KEY_B);
    let path = dir.path().join("app.bin");
    fs::write(&path, image(true)).unwrap();

    let before = fs::read(&path).unwrap();
    let (report, ok) = verify_report(&before, std::slice::from_ref(&ta)).unwrap();
    assert!(!ok && report.contains("no signatures"), "{report}");

    let r = sign_file(&ka, &path, &path).unwrap();
    assert!(r.contains("block:  0") && r.contains("ebus-v5"), "{r}");
    assert!(r.contains(&hex(&ta.id)), "{r}");
    let signed = fs::read(&path).unwrap();
    assert_eq!(signed.len() % 4096, 0);
    let (report, ok) = verify_report(&signed, std::slice::from_ref(&ta)).unwrap();
    assert!(ok && report.contains("valid, key a"), "{report}");
    // no leftover temp files: keys (4) and the image
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5);

    // untrusted key
    let (report, ok) = verify_report(&signed, std::slice::from_ref(&tb)).unwrap();
    assert!(
        !ok && report.contains("key not trusted (signature valid)"),
        "{report}"
    );

    // co-sign into another file; in place file unchanged
    let out = dir.path().join("out.bin");
    let r = sign_file(&kb, &path, &out).unwrap();
    assert!(r.contains("block:  1"), "{r}");
    assert_eq!(fs::read(&path).unwrap(), signed);
    let both = fs::read(&out).unwrap();
    let (report, ok) = verify_report(&both, &[ta.clone(), tb.clone()]).unwrap();
    assert!(ok && report.matches("valid, key").count() == 2, "{report}");
    // only b trusted
    let (_, ok) = verify_report(&both, std::slice::from_ref(&tb)).unwrap();
    assert!(ok);

    // same key again refused, file untouched
    let err = sign_file(&ka, &out, &out).unwrap_err().to_string();
    assert!(err.contains("already signed with this key"), "{err}");
    assert_eq!(fs::read(&out).unwrap(), both);

    // tampered signed image: invalid
    let mut bad = signed.clone();
    let at = bad.len() - 4096 - 1;
    bad[at] ^= 1; // 0xFF padding
    let err = verify_report(&bad, std::slice::from_ref(&ta)).unwrap_err();
    assert!(err.to_string().contains("unexpected data"), "{err}");
    let mut bad = signed.clone();
    bad[0x400] ^= 1;
    EspImage::parse(&bad)
        .unwrap()
        .fix(&mut bad[..image(true).len()]);
    let (report, ok) = verify_report(&bad, std::slice::from_ref(&ta)).unwrap();
    assert!(!ok && report.contains("INVALID"), "{report}");

    // broken checksum is an error
    let mut bad = signed.clone();
    bad[0x400] ^= 1;
    assert!(verify_report(&bad, &[ta]).is_err());
}

#[test]
fn merged_image_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = key_file(dir.path(), "a", KEY_A);
    let mut flash = vec![0xff; 0x10000];
    flash[..4].copy_from_slice(&[0xe9, 1, 2, 0x2f]);
    flash[23] = 0;
    flash.extend(image(true));
    let path = dir.path().join("full.bin");
    fs::write(&path, &flash).unwrap();
    let err = format!("{:#}", sign_file(&ka, &path, &path).unwrap_err());
    assert!(err.contains("merged full-flash image"), "{err}");
    assert_eq!(fs::read(&path).unwrap(), flash);
    let err = format!("{:#}", verify_report(&flash, &[ta]).unwrap_err());
    assert!(err.contains("merged full-flash image"), "{err}");
    let err = format!("{:#}", show_report(&flash, &[]).unwrap_err());
    assert!(err.contains("merged full-flash image"), "{err}");
}

#[test]
fn image_without_block() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, _) = key_file(dir.path(), "a", KEY_A);
    let data = image(false);
    let shown = show_report(&data, &[]).unwrap();
    assert!(shown.contains("no openebus firmware block"), "{shown}");
    assert!(shown.contains("checksum:   ok"), "{shown}");
    assert!(shown.contains("signature sector: none"), "{shown}");
    let path = dir.path().join("old.bin");
    fs::write(&path, &data).unwrap();
    let err = sign_file(&ka, &path, &path).unwrap_err().to_string();
    assert!(err.contains("no openebus firmware block"), "{err}");
    assert_eq!(fs::read(&path).unwrap(), data);
    // garbage
    assert!(show_report(&[1, 2, 3], &[]).is_err());
    let err = sign_file(&ka, &path, &path.with_extension("x")).is_err();
    assert!(err);
}

#[test]
fn show_signed() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = key_file(dir.path(), "a", KEY_A);
    let path = dir.path().join("app.bin");
    fs::write(&path, image(true)).unwrap();
    let unsigned = show_report(&fs::read(&path).unwrap(), &[]).unwrap();
    assert!(unsigned.contains("signature sector: none"), "{unsigned}");
    sign_file(&ka, &path, &path).unwrap();
    let s = show_report(&fs::read(&path).unwrap(), std::slice::from_ref(&ta)).unwrap();
    assert!(s.contains("2023-11-14 22:13:20 UTC (1700000000)"), "{s}");
    assert!(
        s.contains("version:    1.2.3") && s.contains("dirty:      no"),
        "{s}"
    );
    assert!(s.contains("secure version: 9"), "{s}");
    assert!(s.contains("project name:   openebus"), "{s}");
    assert!(
        s.contains(&format!("block 0: key id {} (a): valid", hex(&ta.id))),
        "{s}"
    );
    assert!(
        s.contains("block 1: empty") && s.contains("block 2: empty"),
        "{s}"
    );
    assert!(s.contains("sha-256:    ok"), "{s}");
    // unknown key: no name
    let s = show_report(&fs::read(&path).unwrap(), &[]).unwrap();
    assert!(
        s.contains(&format!("block 0: key id {}: valid", hex(&ta.id))),
        "{s}"
    );
    // damaged data: bad
    let mut data = fs::read(&path).unwrap();
    let at = data.len() - 4096 - 1;
    data[at] = 0;
    let s = show_report(&data, &[]).unwrap();
    assert!(s.contains("BAD"), "{s}");
}

#[test]
fn utc_format() {
    assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
    assert_eq!(utc(951_782_400 + 86399), "2000-02-29 23:59:59 UTC");
}

#[test]
fn publish_writes_image_and_manifest() {
    use openebus_device::updates::Manifest;
    let dir = tempfile::tempdir().unwrap();
    let (ka, ta) = key_file(dir.path(), "a", KEY_A);
    let img = dir.path().join("app.bin");
    fs::write(&img, image(true)).unwrap();
    let server = dir.path().join("srv");

    // unsigned: refused, nothing created
    let err = publish(&server, &img).unwrap_err().to_string();
    assert!(err.contains("not signed"), "{err}");
    assert!(!server.exists());

    sign_file(&ka, &img, &img).unwrap();
    let signed = fs::read(&img).unwrap();
    let report = publish(&server, &img).unwrap();
    assert!(report.contains("ebus-v5 1.2.3 (dev, 5b6ef7f0)"), "{report}");
    let out = server.join("ebus-v5/dev");
    let file = out.join("openebus-ebus-v5-1.2.3.bin");
    assert_eq!(fs::read(&file).unwrap(), signed);
    let m = Manifest::parse(&fs::read(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(m.board, "ebus-v5");
    assert_eq!(m.channel, "dev");
    assert_eq!(m.version, "1.2.3");
    assert_eq!(m.commit, "5b6ef7f0");
    assert_eq!(m.build_time, 1_700_000_000);
    assert_eq!(m.secure_version, 9);
    assert_eq!(m.size as usize, signed.len());
    assert_eq!(m.crc32, openebus_image::sector::crc32(&signed));
    assert_eq!(m.file, "openebus-ebus-v5-1.2.3.bin");
    // the adapter would verify the downloaded file against these
    let (_, ok) = verify_report(&fs::read(&file).unwrap(), std::slice::from_ref(&ta)).unwrap();
    assert!(ok);
    // only the two files, no temp files left
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);

    // publishing again (a newer build of the same version) replaces both
    publish(&server, &img).unwrap();
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2);
}

#[test]
fn publish_refuses_bad_images() {
    let dir = tempfile::tempdir().unwrap();
    let (ka, _) = key_file(dir.path(), "a", KEY_A);
    let server = dir.path().join("srv");
    // no firmware block
    let img = dir.path().join("foreign.bin");
    fs::write(&img, image(false)).unwrap();
    let err = publish(&server, &img).unwrap_err().to_string();
    assert!(err.contains("firmware block"), "{err}");
    // a signature that does not match the data
    let img = dir.path().join("app.bin");
    fs::write(&img, image(true)).unwrap();
    sign_file(&ka, &img, &img).unwrap();
    let mut data = fs::read(&img).unwrap();
    // a damaged signature
    let mut bad = data.clone();
    let sig = data.len() - 4096 + 812 + 10;
    bad[sig] ^= 1;
    // keep the block's CRC right, so the block is present but wrong
    let block = data.len() - 4096;
    let crc = openebus_image::sector::crc32(&bad[block..block + 1196]);
    bad[block + 1196..block + 1200].copy_from_slice(&crc.to_le_bytes());
    fs::write(&img, &bad).unwrap();
    let err = publish(&server, &img).unwrap_err().to_string();
    assert!(err.contains("no valid signature"), "{err}");
    // data after the image (the 0xFF padding) is checked
    let at = data.len() - 4096 - 1;
    data[at] = 0;
    fs::write(&img, &data).unwrap();
    let err = publish(&server, &img).unwrap_err().to_string();
    assert!(err.contains("behind the ESP image"), "{err}");
    // a damaged ESP image is refused too
    data[0x2c0 + 100] ^= 1;
    fs::write(&img, &data).unwrap();
    assert!(publish(&server, &img).is_err());
    assert!(!server.exists());
    // not an image at all
    fs::write(&img, b"hello").unwrap();
    assert!(publish(&server, &img).is_err());
}
