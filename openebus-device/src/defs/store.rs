//! The state and operations of the downloaded device definitions: the
//! [`Store`] on the `defs` partition of a [`DefsFlash`] (decisions:
//! [`crate::defs`], read its documentation first).
//!
//! The library the adapter decodes with ([`Store::library`]) is the built-in
//! general definitions (the base image given to [`Store::new`]) combined with
//! the definition images (`ebus_decode::image`) of the records in `defs`. An
//! image is read in place where the partition is mapped
//! ([`DefsFlash::defs_map`]): it takes no heap. The combined library itself
//! (where the images are, their type and category numbering) is small and
//! rebuilt on every change; the old one is leaked (a few hundred bytes per
//! change).
//!
//! [`Store::install`] takes a definition image (signed as firmware images
//! are, `openebus_image::blob`, or bare when uploaded) and copies it to
//! flash; [`Store::remove`] marks a record obsolete. Obsolete records are
//! erased at the next boot ([`Store::init`]), never while the running
//! firmware may still read them (see the rules at [`DefsFlash`]).
//!
//! The store knows nothing of the device bindings (`crate::values`): the
//! callers tell the values to bind again after a change of the library, and
//! hand in the bound types that are missing.

use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use critical_section::Mutex;
use ebus_decode::image::Image;
use ebus_decode::table::Library;
use log::{error, info, warn};
use openebus_image::Outcome;

use super::{
    CatalogEntry, FORMAT, HEADER_LEN, Header, InstallOutcome, MAX_NAME, O_COMPLETE, O_OBSOLETE,
    Record, SECTOR,
};
use crate::hal::{Clock, DefsFlash};

/// How long a fetched catalog is used before `GET /api/library` asks again.
pub const CATALOG_MAX_AGE_SECS: u64 = 6 * 3600;

/// After a failed fetch, the next one waits this long.
const CATALOG_RETRY_SECS: u64 = 300;

struct State {
    /// The records in use, by slot.
    used: Vec<Record>,
    /// Everything on flash that is not free (used, obsolete, waiting for the
    /// erase at the next boot).
    taken: Vec<Record>,
}

/// The types the update server offers (its `index.json`) and the uptime
/// (seconds) when they were fetched; `None` until the first fetch.
type Catalog = Option<(u64, Vec<CatalogEntry>)>;

/// An installed definition.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Installed {
    pub name: String,
    pub title: String,
    pub slot: u8,
    /// Bytes in flash (header and image, whole sectors).
    pub bytes: u32,
    /// SHA-256 of the image, hex.
    pub digest: String,
}

/// Where a definition file comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Uploaded to the adapter (`POST /api/definitions`): signed or not.
    /// Definitions hold no code, and the user chose the file.
    Upload,
    /// Downloaded from the update server: must be signed by a definitions
    /// key (or an owner key). The signature stands in for TLS certificate
    /// checks, which the downloads do not make.
    Server,
}

/// The definitions of a device: const-constructible, so the firmware keeps
/// it in a `static`; every operation that reaches the flash takes the
/// device's hal.
pub struct Store {
    /// The built-in general definitions (an image).
    base: &'static [u8],
    /// The combined library; null until [`Self::init`] or the first
    /// [`Self::library`].
    current: AtomicPtr<Library<'static>>,
    state: Mutex<RefCell<State>>,
    /// An install or removal is running.
    busy: AtomicBool,
    /// The last download problem per type (cleared when it is installed).
    problems: Mutex<RefCell<Vec<(String, String)>>>,
    catalog: Mutex<RefCell<Catalog>>,
    /// Uptime (seconds) of the last failed fetch of the catalog.
    catalog_failed: Mutex<Cell<Option<u64>>>,
}

/// Guards [`Store::busy`].
struct Busy<'a>(&'a AtomicBool);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The image of a record in the mapped partition, if it reads as the type
/// of its header. Maps the image of the record: call only for records in
/// use (complete, and never written again in this run).
fn image(hal: &impl DefsFlash, r: &Record) -> Option<Image<'static>> {
    let bytes = hal.defs_map(r.offset + HEADER_LEN, r.header.len)?;
    let image = Image::new(bytes).ok()?;
    (image.types() == 1 && image.device_type(0).0 == r.header.name).then_some(image)
}

impl Store {
    /// A store on top of `base`, the image of the built-in general
    /// definitions (`openebus_library::BASE`).
    pub const fn new(base: &'static [u8]) -> Self {
        Self {
            base,
            current: AtomicPtr::new(core::ptr::null_mut()),
            state: Mutex::new(RefCell::new(State {
                used: Vec::new(),
                taken: Vec::new(),
            })),
            busy: AtomicBool::new(false),
            problems: Mutex::new(RefCell::new(Vec::new())),
            catalog: Mutex::new(RefCell::new(None)),
            catalog_failed: Mutex::new(Cell::new(None)),
        }
    }

    fn base(&self) -> Image<'static> {
        // built from the definitions at build time; checked by its tests
        Image::new(self.base).expect("built-in definitions")
    }

    /// The library to decode with.
    pub fn library(&self) -> &'static Library<'static> {
        let mut p = self.current.load(Ordering::Acquire);
        if p.is_null() {
            // before `init`: the built-in definitions only (no
            // compare-exchange on the C3, so under a critical section)
            p = critical_section::with(|_| {
                let p = self.current.load(Ordering::Acquire);
                if !p.is_null() {
                    return p;
                }
                let lib = Library::new(alloc::vec![self.base()]).expect("built-in definitions");
                let new = Box::into_raw(Box::new(lib));
                self.current.store(new, Ordering::Release);
                new
            });
        }
        // SAFETY: leaked here or in `rebuild`, never freed
        unsafe { &*p }
    }

    /// Reads the records at boot, erases what is not used, builds the
    /// library. Call once per boot, before anything reads the partition.
    pub fn init(&self, hal: &impl DefsFlash) {
        let Some(size) = hal.defs_size() else {
            return;
        };
        if hal.defs_sector_size() != SECTOR {
            error!("defs: the flash sector is not {SECTOR} bytes, not used");
            return;
        }
        let records = super::scan(size, |o| {
            let mut header = [0u8; HEADER_LEN as usize];
            hal.defs_copy(o, &mut header).ok().map(|()| header)
        });
        let boot = super::boot(&records, FORMAT);
        for &(from, to) in &boot.erase {
            let mut sector = from;
            while sector < to {
                if let Err(e) = hal.defs_erase(sector) {
                    error!("defs: erasing {from:#x}..{to:#x} failed: {e}");
                    break;
                }
                sector += SECTOR;
            }
        }
        if !boot.erase.is_empty() {
            hal.defs_invalidate();
            info!(
                "defs: {} ranges erased (old, incomplete or of another format)",
                boot.erase.len()
            );
        }
        critical_section::with(|cs| {
            let mut s = self.state.borrow_ref_mut(cs);
            s.taken = boot.used.clone();
            s.used = boot.used;
        });
        self.rebuild(hal);
    }

    /// Builds the combined library from the records in use.
    fn rebuild(&self, hal: &impl DefsFlash) {
        if hal.defs_size().is_none() {
            return;
        }
        let used = critical_section::with(|cs| self.state.borrow_ref(cs).used.clone());
        let mut images = alloc::vec![self.base()];
        let mut names = Vec::new();
        for r in &used {
            match image(hal, r) {
                Some(i) => {
                    images.push(i);
                    names.push(r.header.name.as_str());
                }
                None => error!("defs: record of {} unreadable, not used", r.header.name),
            }
        }
        match Library::new(images) {
            Ok(lib) => {
                info!("defs: {} device types: {}", names.len(), names.join(", "));
                self.current
                    .store(Box::into_raw(Box::new(lib)), Ordering::Release);
            }
            Err(e) => error!("defs: {e}"),
        }
    }

    /// The installed definitions.
    pub fn installed(&self, hal: &impl DefsFlash) -> Vec<Installed> {
        if hal.defs_size().is_none() {
            return Vec::new();
        }
        critical_section::with(|cs| self.state.borrow_ref(cs).used.clone())
            .iter()
            .map(|r| Installed {
                name: r.header.name.clone(),
                title: image(hal, r).map_or_else(String::new, |i| i.device_type(0).1.to_string()),
                slot: r.header.slot,
                bytes: u32::from(r.header.sectors) * SECTOR,
                digest: hex(&r.header.digest),
            })
            .collect()
    }

    /// Type `name` is installed.
    pub fn is_installed(&self, name: &str) -> bool {
        critical_section::with(|cs| {
            self.state
                .borrow_ref(cs)
                .used
                .iter()
                .any(|r| r.header.name == name)
        })
    }

    /// Free bytes in the partition (largest free run).
    pub fn free_bytes(&self, hal: &impl DefsFlash) -> u32 {
        let Some(size) = hal.defs_size() else {
            return 0;
        };
        let taken = critical_section::with(|cs| self.state.borrow_ref(cs).taken.clone());
        let mut sectors = (size / SECTOR) as u16;
        while sectors > 0 && super::place(&taken, size, sectors).is_none() {
            sectors -= 1;
        }
        u32::from(sectors) * SECTOR
    }

    /// An install or removal is running.
    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::Relaxed)
    }

    fn take_busy(&self) -> Result<Busy<'_>, String> {
        let was = critical_section::with(|_| {
            let was = self.busy.load(Ordering::Relaxed);
            self.busy.store(true, Ordering::Relaxed);
            was
        });
        if was {
            return Err("another definition is being installed".into());
        }
        Ok(Busy(&self.busy))
    }

    /// Installs a definition file (replacing an older version of the same
    /// type): a definition image, signed (`openebus definitions build`) or,
    /// if uploaded, also bare. The caller binds the devices again (the
    /// library changed) after an [`InstallOutcome::Installed`].
    ///
    /// `trusted`: the key ids a [`Source::Server`] file may be signed by.
    /// `ready` is asked once the install is under way (nothing else
    /// installs): the platform may refuse to write the partition now.
    pub async fn install(
        &self,
        hal: &(impl DefsFlash + Clock),
        trusted: &[[u8; 32]],
        file: &[u8],
        source: Source,
        ready: impl FnOnce() -> Result<(), String>,
    ) -> Result<InstallOutcome, String> {
        let _busy = self.take_busy()?;
        ready()?;
        let Some(size) = hal.defs_size() else {
            return Err(
                "no definitions partition (old partition table: update the firmware first)".into(),
            );
        };
        let data = match source {
            Source::Server => {
                let Some((data, report)) = openebus_image::blob::verify(file, trusted) else {
                    return Err("not a signed definition file".into());
                };
                if report.outcome() != Outcome::Signed {
                    return Err("the definition file is not signed by a trusted key".into());
                }
                data
            }
            // with or without a signature block, whoever signed it
            Source::Upload => openebus_image::blob::split(file).map_or(file, |(data, _)| data),
        };
        let new = Image::new(data).map_err(|e| e.to_string())?;
        new.check().map_err(|e| e.to_string())?;
        if new.types() != 1 {
            return Err("a definition file must hold exactly one device type".into());
        }
        let name = String::from(new.device_type(0).0);
        if name.is_empty() || name.len() > MAX_NAME {
            return Err(format!("invalid type name {name:?}"));
        }
        // the base and the new image must combine
        Library::new(alloc::vec![self.base(), new]).map_err(|e| e.to_string())?;
        let digest = openebus_image::blob::digest(data);
        let (used, taken) = critical_section::with(|cs| {
            let s = self.state.borrow_ref(cs);
            (s.used.clone(), s.taken.clone())
        });
        let old = used.iter().find(|r| r.header.name == name).cloned();
        if old.as_ref().is_some_and(|r| r.header.digest == digest) {
            return Ok(InstallOutcome::Unchanged { name });
        }
        let slot = super::slot_for(&used, &name).ok_or("no free slot (32 device types)")?;
        let len = data.len() as u32;
        let sectors = super::sectors_for(len);
        let at = super::place(&taken, size, sectors).ok_or_else(|| {
            format!(
                "not enough space: {} KB needed, {} KB free (restart to free the space of removed definitions)",
                u32::from(sectors) * 4,
                self.free_bytes(hal) / 1024
            )
        })?;
        let header = Header {
            slot,
            sectors,
            format: FORMAT,
            len,
            seq: super::next_seq(&taken),
            digest,
            name: name.clone(),
        };
        info!("defs: installing {name} into slot {slot}: {len} bytes at {at:#x}");
        // The sectors are free: no record there, so nothing was ever mapped
        // from them in this run (see `DefsFlash`).
        let end = at + u32::from(sectors) * SECTOR;
        let mut sector = at;
        while sector < end {
            hal.defs_erase(sector)
                .map_err(|e| format!("erase failed: {e}"))?;
            sector += SECTOR;
            hal.sleep_ms(1).await;
        }
        hal.defs_write(at, &header.encode())
            .map_err(|e| format!("header write failed: {e}"))?;
        // a sector at a time, the last one padded to whole words
        let mut buf = Vec::with_capacity(SECTOR as usize);
        for (i, chunk) in data.chunks(SECTOR as usize).enumerate() {
            buf.clear();
            buf.extend_from_slice(chunk);
            while !buf.len().is_multiple_of(4) {
                buf.push(0xff);
            }
            let to = at + HEADER_LEN + (i as u32) * SECTOR;
            hal.defs_write(to, &buf)
                .map_err(|e| format!("flash write failed: {e}"))?;
            hal.sleep_ms(1).await;
        }
        hal.defs_invalidate();
        // read it back before it counts (by copying: nothing of a record
        // that is not complete yet may be borrowed, it may be erased again
        // by the next install)
        let mut back = Vec::with_capacity(SECTOR as usize);
        for (i, chunk) in data.chunks(SECTOR as usize).enumerate() {
            back.clear();
            back.resize(chunk.len(), 0);
            let from = at + HEADER_LEN + (i as u32) * SECTOR;
            if hal.defs_copy(from, &mut back).is_err() || back != chunk {
                return Err("the written definition does not read back".into());
            }
        }
        hal.defs_write(at + O_COMPLETE, &[0; 4])
            .map_err(|e| format!("write failed: {e}"))?;
        hal.defs_invalidate();
        let record = Record {
            offset: at,
            header,
            state: super::State::Complete,
        };
        if let Some(old) = &old {
            Self::mark_obsolete(hal, old);
        }
        critical_section::with(|cs| {
            let mut s = self.state.borrow_ref_mut(cs);
            s.used.retain(|r| r.header.name != name);
            s.used.push(record.clone());
            ebus_decode::sort::sort_by_key(&mut s.used, |r| r.header.slot);
            s.taken.push(record);
        });
        self.rebuild(hal);
        let bytes = u32::from(sectors) * SECTOR;
        info!("defs: {name} installed ({bytes} bytes)");
        Ok(InstallOutcome::Installed { name, bytes })
    }

    fn mark_obsolete(hal: &impl DefsFlash, r: &Record) {
        // the state word is in the header, outside the image that may be
        // borrowed
        if let Err(e) = hal.defs_write(r.offset + O_OBSOLETE, &[0; 4]) {
            warn!("defs: marking {} obsolete failed: {e}", r.header.name);
        }
        hal.defs_invalidate();
    }

    /// Removes type `name` (its space is free after the next restart). The
    /// caller binds the devices again.
    pub fn remove(&self, hal: &impl DefsFlash, name: &str) -> Result<(), String> {
        let _busy = self.take_busy()?;
        if hal.defs_size().is_none() {
            return Err("no definitions partition".into());
        }
        let old = critical_section::with(|cs| {
            let mut s = self.state.borrow_ref_mut(cs);
            let i = s.used.iter().position(|r| r.header.name == name)?;
            Some(s.used.remove(i))
        })
        .ok_or_else(|| format!("{name} is not installed"))?;
        self.rebuild(hal);
        Self::mark_obsolete(hal, &old);
        info!("defs: {name} removed");
        Ok(())
    }

    /// Marks every installed definition obsolete (factory reset): they are
    /// erased at the next boot, and used until then.
    pub fn forget_all(&self, hal: &impl DefsFlash) {
        if hal.defs_size().is_none() {
            return;
        }
        let used = critical_section::with(|cs| self.state.borrow_ref(cs).used.clone());
        for r in &used {
            Self::mark_obsolete(hal, r);
        }
    }

    // -----------------------------------------------------------------------
    // Downloads and status

    fn set_problem(&self, name: &str, problem: Option<&str>) {
        critical_section::with(|cs| {
            let mut p = self.problems.borrow_ref_mut(cs);
            p.retain(|(n, _)| n != name);
            if let Some(problem) = problem {
                p.push((name.to_string(), problem.to_string()));
            }
        });
    }

    /// Downloads of `types` failed.
    pub fn download_failed(&self, types: &[String], why: &str) {
        for t in types {
            self.set_problem(t, Some(why));
        }
    }

    /// Installs a file the update task fetched for type `name` (it must be
    /// signed by a key of `trusted`); the problem of `name` is set or
    /// cleared. The result is [`Self::install`]'s; the caller binds the
    /// devices again after an install.
    pub async fn install_downloaded(
        &self,
        hal: &(impl DefsFlash + Clock),
        trusted: &[[u8; 32]],
        name: &str,
        file: &[u8],
        ready: impl FnOnce() -> Result<(), String>,
    ) -> Option<InstallOutcome> {
        let result = match self
            .install(hal, trusted, file, Source::Server, ready)
            .await
        {
            Ok(
                InstallOutcome::Installed { name: ref got, .. }
                | InstallOutcome::Unchanged { name: ref got },
            ) if got != name => Err(format!("the server sent {got} instead")),
            other => other,
        };
        match result {
            Ok(outcome) => {
                self.set_problem(name, None);
                Some(outcome)
            }
            Err(e) => {
                warn!("defs: {name}: {e}");
                self.set_problem(name, Some(&e));
                None
            }
        }
    }

    /// `GET /api/definitions`; `missing`: the bound types not installed
    /// (`values::Store::missing_types`).
    pub fn status_json(&self, hal: &impl DefsFlash, missing: Vec<String>) -> String {
        #[derive(serde::Serialize)]
        struct Problem<'a> {
            name: &'a str,
            error: &'a str,
        }
        #[derive(serde::Serialize)]
        struct Status<'a> {
            /// No `defs` partition (old partition table).
            available: bool,
            installed: Vec<Installed>,
            /// Bound types not installed.
            missing: Vec<String>,
            problems: Vec<Problem<'a>>,
            free: u32,
            size: u32,
        }
        let problems = critical_section::with(|cs| self.problems.borrow_ref(cs).clone());
        let status = Status {
            available: hal.defs_size().is_some(),
            installed: self.installed(hal),
            missing,
            problems: problems
                .iter()
                .map(|(n, e)| Problem { name: n, error: e })
                .collect(),
            free: self.free_bytes(hal),
            size: hal.defs_size().unwrap_or(0),
        };
        serde_json::to_string(&status).unwrap_or_default()
    }

    /// Stores the catalog the update server offers.
    pub fn set_catalog(&self, hal: &impl Clock, types: Vec<CatalogEntry>) {
        let now = hal.now_ms() / 1000;
        critical_section::with(|cs| *self.catalog.borrow_ref_mut(cs) = Some((now, types)));
    }

    /// The catalog could not be fetched (asked again after a while).
    pub fn catalog_failed(&self, hal: &impl Clock) {
        let now = hal.now_ms() / 1000;
        critical_section::with(|cs| self.catalog_failed.borrow(cs).set(Some(now)));
    }

    /// Whether the catalog should be fetched: missing or older than
    /// [`CATALOG_MAX_AGE_SECS`], and no fetch failed in the last minutes.
    pub fn catalog_stale(&self, hal: &impl Clock) -> bool {
        let now = hal.now_ms() / 1000;
        critical_section::with(|cs| {
            let failed_recently = self
                .catalog_failed
                .borrow(cs)
                .get()
                .is_some_and(|at| now.saturating_sub(at) < CATALOG_RETRY_SECS);
            !failed_recently
                && self
                    .catalog
                    .borrow_ref(cs)
                    .as_ref()
                    .is_none_or(|(at, _)| now.saturating_sub(*at) > CATALOG_MAX_AGE_SECS)
        })
    }

    /// `GET /api/library`: the device types the update server offers
    /// (installed or not) and installed types not among them, with
    /// `installed`; `catalog` is false while the server's list is unknown (no
    /// server, not reachable yet).
    pub fn library_json(&self) -> String {
        #[derive(serde::Serialize)]
        struct Type<'a> {
            name: &'a str,
            title: &'a str,
            description: &'a str,
            installed: bool,
        }
        #[derive(serde::Serialize)]
        struct Types<'a> {
            types: Vec<Type<'a>>,
            catalog: bool,
        }
        let lib = self.library();
        let catalog = critical_section::with(|cs| {
            self.catalog.borrow_ref(cs).as_ref().map(|(_, c)| c.clone())
        });
        let offered = catalog.as_deref().unwrap_or_default();
        let mut types: Vec<Type<'_>> = offered
            .iter()
            .map(|e| Type {
                name: &e.name,
                title: &e.title,
                description: &e.description,
                installed: lib.type_index(&e.name).is_some(),
            })
            .collect();
        for t in lib.types() {
            if !t.name.is_empty() && !offered.iter().any(|e| e.name == t.name) {
                types.push(Type {
                    name: t.name,
                    title: t.title,
                    description: t.description,
                    installed: true,
                });
            }
        }
        ebus_decode::sort::sort_by_key(&mut types, |t| t.name);
        serde_json::to_string(&Types {
            types,
            catalog: catalog.is_some(),
        })
        .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use embassy_futures::block_on;

    use super::*;
    use crate::defs::fixtures::{A, B, base, device_image, key_id, signed};
    use crate::hal::mem::{DEFS_SIZE, Mem};

    fn store() -> Store {
        Store::new(base())
    }

    /// A boot: the run before is over, the records are read.
    fn boot(mem: &Mem) -> Store {
        mem.reboot();
        let s = store();
        s.init(mem);
        s
    }

    fn install(
        s: &Store,
        mem: &Mem,
        file: &[u8],
        source: Source,
    ) -> Result<InstallOutcome, String> {
        block_on(s.install(mem, &[key_id(A)], file, source, || Ok(())))
    }

    fn names(s: &Store, mem: &Mem) -> Vec<String> {
        s.installed(mem).into_iter().map(|i| i.name).collect()
    }

    fn json(s: &Store, mem: &Mem) -> serde_json::Value {
        serde_json::from_str(&s.status_json(mem, Vec::new())).unwrap()
    }

    #[test]
    fn empty_partition_has_the_built_in_library_only() {
        let mem = Mem::new();
        let s = boot(&mem);
        assert!(names(&s, &mem).is_empty());
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE);
        assert!(s.library().type_index("acme/heater").is_none());
        let j = json(&s, &mem);
        assert_eq!(j["available"], true);
        assert_eq!(j["size"], DEFS_SIZE);
        assert_eq!(j["free"], DEFS_SIZE);
    }

    #[test]
    fn upload_installs_and_survives_a_reboot() {
        let mem = Mem::new();
        let s = boot(&mem);
        let image = device_image("acme/heater", "Acme heater");
        let out = install(&s, &mem, &image, Source::Upload).unwrap();
        assert_eq!(
            out,
            InstallOutcome::Installed {
                name: "acme/heater".into(),
                bytes: 4096
            }
        );
        assert!(s.is_installed("acme/heater"));
        assert!(s.library().type_index("acme/heater").is_some());
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE - 4096);
        let list = s.installed(&mem);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "Acme heater");
        assert_eq!(list[0].digest, hex(&openebus_image::blob::digest(&image)));
        // the same file again changes nothing
        assert_eq!(
            install(&s, &mem, &image, Source::Upload).unwrap(),
            InstallOutcome::Unchanged {
                name: "acme/heater".into()
            }
        );
        assert_eq!(mem.defs_used_sectors(), 1);

        let s = boot(&mem);
        assert_eq!(names(&s, &mem), ["acme/heater"]);
        assert!(s.library().type_index("acme/heater").is_some());
    }

    #[test]
    fn signed_files_are_installed_with_or_without_the_signature_block() {
        let mem = Mem::new();
        let s = boot(&mem);
        let image = device_image("acme/heater", "Acme heater");
        // whoever signed an upload
        let by_b = signed(&image, B);
        install(&s, &mem, &by_b, Source::Upload).unwrap();
        // the same image bare: the same version
        assert!(matches!(
            install(&s, &mem, &image, Source::Upload),
            Ok(InstallOutcome::Unchanged { .. })
        ));
    }

    #[test]
    fn garbage_is_refused() {
        let mem = Mem::new();
        let s = boot(&mem);
        assert!(install(&s, &mem, b"not an image", Source::Upload).is_err());
        assert!(install(&s, &mem, &[], Source::Upload).is_err());
        assert!(names(&s, &mem).is_empty());
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE);
        // a failed install does not keep the store busy
        assert!(!s.busy());
    }

    #[test]
    fn a_download_needs_a_signature_of_a_trusted_key() {
        let mem = Mem::new();
        let s = boot(&mem);
        let image = device_image("acme/heater", "Acme heater");
        let err = install(&s, &mem, &image, Source::Server).unwrap_err();
        assert_eq!(err, "not a signed definition file");
        let err = install(&s, &mem, &signed(&image, B), Source::Server).unwrap_err();
        assert_eq!(err, "the definition file is not signed by a trusted key");
        assert!(names(&s, &mem).is_empty());
        // trusted by one of two signatures
        let both = {
            let once = signed(&image, B);
            openebus_image::sign::sign_blob(
                &once,
                &openebus_image::keys::parse_private_pem(include_str!(
                    "../../../openebus-image/tests/fixtures/keys/a.pem"
                ))
                .unwrap(),
            )
            .unwrap()
            .0
        };
        install(&s, &mem, &both, Source::Server).unwrap();
        assert_eq!(names(&s, &mem), ["acme/heater"]);
    }

    #[test]
    fn download_problems_are_listed_until_installed() {
        let mem = Mem::new();
        let s = boot(&mem);
        let image = device_image("acme/heater", "Acme heater");
        s.download_failed(&["acme/heater".into(), "acme/other".into()], "offline");
        let j = json(&s, &mem);
        assert_eq!(j["problems"].as_array().unwrap().len(), 2);
        assert_eq!(j["problems"][0]["error"], "offline");
        // an unsigned file is a problem of its own
        let out =
            block_on(s.install_downloaded(&mem, &[key_id(A)], "acme/heater", &image, || Ok(())));
        assert!(out.is_none());
        assert_eq!(
            json(&s, &mem)["problems"][1]["error"],
            "not a signed definition file"
        );
        // the right one clears it
        let out = block_on(s.install_downloaded(
            &mem,
            &[key_id(A)],
            "acme/heater",
            &signed(&image, A),
            || Ok(()),
        ));
        assert!(matches!(out, Some(InstallOutcome::Installed { .. })));
        let j = json(&s, &mem);
        assert_eq!(j["problems"].as_array().unwrap().len(), 1);
        assert_eq!(j["problems"][0]["name"], "acme/other");
        // a file for another type than asked
        let other = signed(&device_image("acme/boiler", "Boiler"), A);
        let out = block_on(s.install_downloaded(&mem, &[key_id(A)], "acme/x", &other, || Ok(())));
        assert!(out.is_none());
        let j = json(&s, &mem);
        let problem = j["problems"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "acme/x")
            .unwrap();
        assert_eq!(problem["error"], "the server sent acme/boiler instead");
    }

    #[test]
    fn a_new_version_replaces_the_old_one_which_goes_at_the_next_boot() {
        let mem = Mem::new();
        let s = boot(&mem);
        install(&s, &mem, &device_image("acme/heater", "v1"), Source::Upload).unwrap();
        install(&s, &mem, &device_image("acme/heater", "v2"), Source::Upload).unwrap();
        let list = s.installed(&mem);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].title, "v2");
        assert_eq!(list[0].slot, 0);
        // both are on flash until the boot: the space of v1 is not free
        assert_eq!(mem.defs_used_sectors(), 2);
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE - 2 * 4096);
        let s = boot(&mem);
        assert_eq!(s.installed(&mem)[0].title, "v2");
        assert_eq!(mem.defs_used_sectors(), 1);
        // the largest free run: v2 sits behind the sector v1 had
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE - 2 * 4096);
    }

    #[test]
    fn removing_unlists_at_once_and_frees_the_space_at_the_next_boot() {
        let mem = Mem::new();
        let s = boot(&mem);
        install(&s, &mem, &device_image("acme/heater", "v1"), Source::Upload).unwrap();
        assert_eq!(
            s.remove(&mem, "acme/other").unwrap_err(),
            "acme/other is not installed"
        );
        s.remove(&mem, "acme/heater").unwrap();
        assert!(names(&s, &mem).is_empty());
        assert!(s.library().type_index("acme/heater").is_none());
        // the record is still on flash (the old library may borrow from it)
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE - 4096);
        assert_eq!(mem.defs_used_sectors(), 1);
        let s = boot(&mem);
        assert!(names(&s, &mem).is_empty());
        assert_eq!(s.free_bytes(&mem), DEFS_SIZE);
        assert_eq!(mem.defs_used_sectors(), 0);
    }

    #[test]
    fn a_factory_reset_forgets_everything_at_the_next_boot() {
        let mem = Mem::new();
        let s = boot(&mem);
        install(&s, &mem, &device_image("acme/heater", "v1"), Source::Upload).unwrap();
        install(&s, &mem, &device_image("acme/boiler", "b"), Source::Upload).unwrap();
        s.forget_all(&mem);
        // used until then
        assert_eq!(names(&s, &mem).len(), 2);
        let s = boot(&mem);
        assert!(names(&s, &mem).is_empty());
        assert_eq!(mem.defs_used_sectors(), 0);
    }

    #[test]
    fn types_get_slots_and_the_partition_fills_up() {
        let mem = Mem::with_defs_size(3 * 4096);
        let s = boot(&mem);
        install(&s, &mem, &device_image("acme/a", "a"), Source::Upload).unwrap();
        install(&s, &mem, &device_image("acme/b", "b"), Source::Upload).unwrap();
        install(&s, &mem, &device_image("acme/c", "c"), Source::Upload).unwrap();
        let slots: Vec<u8> = s.installed(&mem).iter().map(|i| i.slot).collect();
        assert_eq!(slots, [0, 1, 2]);
        let err = install(&s, &mem, &device_image("acme/d", "d"), Source::Upload).unwrap_err();
        assert!(err.starts_with("not enough space"), "{err}");
        s.remove(&mem, "acme/b").unwrap();
        // still full until the boot
        assert!(install(&s, &mem, &device_image("acme/d", "d"), Source::Upload).is_err());
        let s = boot(&mem);
        install(&s, &mem, &device_image("acme/d", "d"), Source::Upload).unwrap();
        let slots: Vec<(String, u8)> = s
            .installed(&mem)
            .into_iter()
            .map(|i| (i.name, i.slot))
            .collect();
        assert_eq!(
            slots,
            [
                ("acme/a".into(), 0),
                ("acme/d".into(), 1),
                ("acme/c".into(), 2)
            ]
        );
    }

    #[test]
    fn no_partition() {
        let mem = Mem::with_defs_size(0);
        let s = boot(&mem);
        let err = install(&s, &mem, &device_image("acme/heater", "v"), Source::Upload).unwrap_err();
        assert!(err.starts_with("no definitions partition"), "{err}");
        assert!(s.remove(&mem, "acme/heater").is_err());
        let j = json(&s, &mem);
        assert_eq!(j["available"], false);
        assert_eq!(j["size"], 0);
        assert_eq!(j["free"], 0);
        // the built-in definitions work
        assert!(s.library().types().count() > 0 || s.library().categories().count() > 0);
    }

    #[test]
    fn an_incomplete_record_is_erased_at_boot() {
        let mem = Mem::new();
        let s = boot(&mem);
        // power lost after the header: a header without the complete word
        let header = Header {
            slot: 0,
            sectors: 1,
            format: FORMAT,
            len: 10,
            seq: 1,
            digest: [1; 32],
            name: "acme/heater".into(),
        };
        mem.defs_write(0, &header.encode()).unwrap();
        mem.defs_write(HEADER_LEN, &[0x12; 12]).unwrap();
        assert_eq!(mem.defs_used_sectors(), 1);
        let s2 = boot(&mem);
        assert!(names(&s2, &mem).is_empty());
        assert_eq!(mem.defs_used_sectors(), 0);
        drop(s);
    }

    #[test]
    fn a_failed_write_leaves_the_space_free() {
        let mem = Mem::new();
        let s = boot(&mem);
        mem.fail_writes.set(true);
        let err = install(&s, &mem, &device_image("acme/heater", "v"), Source::Upload).unwrap_err();
        assert!(err.starts_with("erase failed"), "{err}");
        mem.fail_writes.set(false);
        assert!(!s.busy());
        install(&s, &mem, &device_image("acme/heater", "v"), Source::Upload).unwrap();
        // the sectors of a failed install were never borrowed: reusing
        // them did not trip the soundness check of the memory
        assert_eq!(names(&s, &mem), ["acme/heater"]);
    }

    #[test]
    fn the_platform_may_refuse() {
        let mem = Mem::new();
        let s = boot(&mem);
        let image = device_image("acme/heater", "v");
        let r = block_on(s.install(&mem, &[], &image, Source::Upload, || {
            Err("migrating".into())
        }));
        assert_eq!(r.unwrap_err(), "migrating");
        assert!(!s.busy());
    }

    #[test]
    fn catalog_age_and_failures() {
        let mem = Mem::new();
        let s = boot(&mem);
        assert!(s.catalog_stale(&mem));
        let entry = |name: &str| CatalogEntry {
            name: name.into(),
            title: "T".into(),
            description: "D".into(),
        };
        s.set_catalog(&mem, vec![entry("acme/heater"), entry("acme/boiler")]);
        assert!(!s.catalog_stale(&mem));
        mem.advance_ms((CATALOG_MAX_AGE_SECS + 1) * 1000);
        assert!(s.catalog_stale(&mem));
        // after a failure the next fetch waits
        s.catalog_failed(&mem);
        assert!(!s.catalog_stale(&mem));
        mem.advance_ms((CATALOG_RETRY_SECS + 1) * 1000);
        assert!(s.catalog_stale(&mem));
    }

    #[test]
    fn library_lists_the_catalog_and_the_installed_types() {
        let mem = Mem::new();
        let s = boot(&mem);
        let j: serde_json::Value = serde_json::from_str(&s.library_json()).unwrap();
        assert_eq!(j["catalog"], false);
        assert!(j["types"].as_array().unwrap().is_empty());
        install(
            &s,
            &mem,
            &device_image("acme/heater", "Heater"),
            Source::Upload,
        )
        .unwrap();
        s.set_catalog(
            &mem,
            vec![CatalogEntry {
                name: "acme/boiler".into(),
                title: "Boiler".into(),
                description: "d".into(),
            }],
        );
        let j: serde_json::Value = serde_json::from_str(&s.library_json()).unwrap();
        assert_eq!(j["catalog"], true);
        let types = j["types"].as_array().unwrap();
        assert_eq!(types.len(), 2);
        assert_eq!(types[0]["name"], "acme/boiler");
        assert_eq!(types[0]["installed"], false);
        assert_eq!(types[1]["name"], "acme/heater");
        assert_eq!(types[1]["installed"], true);
        assert_eq!(types[1]["title"], "Heater");
    }

    #[test]
    #[should_panic(expected = "may still be read")]
    fn the_memory_refuses_to_erase_what_the_library_borrows() {
        let mem = Mem::new();
        let s = boot(&mem);
        install(&s, &mem, &device_image("acme/heater", "v"), Source::Upload).unwrap();
        s.remove(&mem, "acme/heater").unwrap();
        // erasing the obsolete record before the boot would pull the image
        // out from under the library that borrows it
        let _ = mem.defs_erase(0);
    }
}
