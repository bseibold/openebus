//! The web interface's files, embedded by `build.rs` (gzipped where smaller).

/// One embedded file.
pub struct File {
    pub content_type: &'static str,
    /// `data` is gzip-compressed (sent with `Content-Encoding: gzip`).
    pub gzip: bool,
    pub data: &'static [u8],
}

include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));

/// The file at `path` (relative, e.g. `assets/index-1a2b.js`).
pub fn file(path: &str) -> Option<&'static File> {
    FILES.iter().find(|(name, _)| *name == path).map(|(_, f)| f)
}
