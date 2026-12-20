//! The web interface served from a directory (a built `firmware-ui/dist`).

use std::collections::HashMap;
use std::io;
use std::path::Path;

use openebus_device::server::File;

/// The files of the web interface by path (`index.html`, `assets/app.js`).
pub type Files = HashMap<String, &'static File>;

/// Reads all files below `dir` into memory for the life of the process
/// (`.gz` files are served as stored, with `Content-Encoding: gzip`).
pub fn load(dir: &Path) -> io::Result<Files> {
    let mut files = Files::new();
    walk(dir, "", &mut files)?;
    Ok(files)
}

fn walk(dir: &Path, prefix: &str, files: &mut Files) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{prefix}{name}");
        if entry.file_type()?.is_dir() {
            walk(&entry.path(), &format!("{path}/"), files)?;
            continue;
        }
        let data: &'static [u8] = Box::leak(std::fs::read(entry.path())?.into_boxed_slice());
        let (path, gzip) = match path.strip_suffix(".gz") {
            Some(plain) => (plain.to_string(), true),
            None => (path, false),
        };
        let file = Box::leak(Box::new(File {
            content_type: content_type(&path),
            gzip,
            data,
        }));
        files.insert(path, file);
    }
    Ok(())
}

/// The content type for a file name.
pub fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
