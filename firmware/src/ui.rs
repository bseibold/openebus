//! The web interface's files, embedded by `build.rs` (gzipped where smaller).

pub use openebus_device::server::File;

include!(concat!(env!("OUT_DIR"), "/ui_files.rs"));

/// The file at `path` (relative, e.g. `assets/index-1a2b.js`).
pub fn file(path: &str) -> Option<&'static File> {
    FILES.iter().find(|(name, _)| *name == path).map(|(_, f)| f)
}
