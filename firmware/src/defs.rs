//! Downloaded device definitions in the `defs` partition (decisions:
//! `openebus_device::defs`, read its documentation first).
//!
//! The library the adapter decodes with ([`library`]) is the built-in
//! general definitions (`openebus_library::BASE`) combined with the
//! definition images (`ebus_decode::image`) of the records in `defs`. An
//! image is read in place where the partition is mapped (`flashmap`): it
//! takes no heap. The combined library itself (where the images are, their
//! type and category numbering) is small and rebuilt on every change; the
//! old one is leaked (a few hundred bytes per change).
//!
//! [`install`] takes a signed definition image (signature as for firmware
//! images, `openebus_image::blob`) and copies it to flash; [`remove`] marks
//! a record obsolete. Obsolete records are erased at the next boot, never
//! while the running firmware may still read them.

use core::cell::RefCell;
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use critical_section::Mutex;
use ebus_decode::image::Image;
use ebus_decode::table::Library;
use log::{error, info, warn};
use openebus_device::defs::{
    self as store, CatalogEntry, FORMAT, HEADER_LEN, Header, O_COMPLETE, O_OBSOLETE, Record,
};
use openebus_image::Outcome;
use openebus_library::BASE;

use crate::{flash, flashmap};

/// The combined library; null until [`init`].
static CURRENT: AtomicPtr<Library<'static>> = AtomicPtr::new(core::ptr::null_mut());

struct State {
    /// The records in use, by slot.
    used: Vec<Record>,
    /// Everything on flash that is not free (used, obsolete, waiting for the
    /// erase at the next boot).
    taken: Vec<Record>,
}

static STATE: Mutex<RefCell<State>> = Mutex::new(RefCell::new(State {
    used: Vec::new(),
    taken: Vec::new(),
}));

/// An install or removal is running.
static BUSY: AtomicBool = AtomicBool::new(false);

fn base() -> Image<'static> {
    // built from the definitions at build time; checked by its tests
    Image::new(BASE).expect("built-in definitions")
}

/// The library to decode with.
pub fn library() -> &'static Library<'static> {
    let mut p = CURRENT.load(Ordering::Acquire);
    if p.is_null() {
        // before `init`: the built-in definitions only (no compare-exchange
        // on the C3, so under a critical section)
        p = critical_section::with(|_| {
            let p = CURRENT.load(Ordering::Acquire);
            if !p.is_null() {
                return p;
            }
            let lib = Library::new(alloc::vec![base()]).expect("built-in definitions");
            let new = Box::into_raw(Box::new(lib));
            CURRENT.store(new, Ordering::Release);
            new
        });
    }
    // SAFETY: leaked here or in `rebuild`, never freed
    unsafe { &*p }
}

/// The image of a record in the mapped partition, if it reads as the type
/// of its header.
fn image(part: &'static [u8], r: &Record) -> Option<Image<'static>> {
    let at = (r.offset + HEADER_LEN) as usize;
    let bytes = part.get(at..at + r.header.len as usize)?;
    let image = Image::new(bytes).ok()?;
    (image.types() == 1 && image.device_type(0).0 == r.header.name).then_some(image)
}

/// Reads the records at boot, erases what is not used, builds the library.
/// Call after `flashmap::init`.
pub fn init() {
    let (Some(part), Some((offset, size))) = (flashmap::defs(), flashmap::partition()) else {
        return;
    };
    let records = store::scan(size, |o| part.get(o as usize..(o + HEADER_LEN) as usize));
    let boot = store::boot(&records, FORMAT);
    for &(from, to) in &boot.erase {
        if let Err(e) = flash().erase(offset + from, offset + to) {
            error!("defs: erasing {from:#x}..{to:#x} failed: {e:?}");
        }
    }
    if !boot.erase.is_empty() {
        flashmap::invalidate();
        info!(
            "defs: {} ranges erased (old, incomplete or of another format)",
            boot.erase.len()
        );
    }
    critical_section::with(|cs| {
        let mut s = STATE.borrow_ref_mut(cs);
        s.taken = boot.used.clone();
        s.used = boot.used;
    });
    rebuild();
}

/// Builds the combined library from the records in use.
fn rebuild() {
    let Some(part) = flashmap::defs() else {
        return;
    };
    let used = critical_section::with(|cs| STATE.borrow_ref(cs).used.clone());
    let mut images = alloc::vec![base()];
    let mut names = Vec::new();
    for r in &used {
        match image(part, r) {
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
            CURRENT.store(Box::into_raw(Box::new(lib)), Ordering::Release);
        }
        Err(e) => error!("defs: {e}"),
    }
}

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

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The installed definitions.
pub fn installed() -> Vec<Installed> {
    let Some(part) = flashmap::defs() else {
        return Vec::new();
    };
    critical_section::with(|cs| STATE.borrow_ref(cs).used.clone())
        .iter()
        .map(|r| Installed {
            name: r.header.name.clone(),
            title: image(part, r).map_or_else(String::new, |i| i.device_type(0).1.to_string()),
            slot: r.header.slot,
            bytes: u32::from(r.header.sectors) * store::SECTOR,
            digest: hex(&r.header.digest),
        })
        .collect()
}

/// Type `name` is installed.
pub fn is_installed(name: &str) -> bool {
    critical_section::with(|cs| {
        STATE
            .borrow_ref(cs)
            .used
            .iter()
            .any(|r| r.header.name == name)
    })
}

/// Free bytes in the partition (largest free run).
pub fn free_bytes() -> u32 {
    let Some((_, size)) = flashmap::partition() else {
        return 0;
    };
    let taken = critical_section::with(|cs| STATE.borrow_ref(cs).taken.clone());
    let mut sectors = (size / store::SECTOR) as u16;
    while sectors > 0 && store::place(&taken, size, sectors).is_none() {
        sectors -= 1;
    }
    u32::from(sectors) * store::SECTOR
}

/// What an install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed {
        name: String,
        bytes: u32,
    },
    /// This version is installed already.
    Unchanged {
        name: String,
    },
}

/// An install or removal is running.
pub fn busy() -> bool {
    BUSY.load(Ordering::Relaxed)
}

/// Guards [`BUSY`].
struct Busy;

impl Busy {
    fn take() -> Result<Self, String> {
        let was = critical_section::with(|_| {
            let was = BUSY.load(Ordering::Relaxed);
            BUSY.store(true, Ordering::Relaxed);
            was
        });
        if was {
            return Err("another definition is being installed".into());
        }
        Ok(Self)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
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

/// Installs a definition file (replacing an older version of the same
/// type): a definition image, signed (`openebus definitions build`) or, if
/// uploaded, also bare. The library is rebuilt and the devices bound again.
pub async fn install(file: &[u8], source: Source) -> Result<InstallOutcome, String> {
    let _busy = Busy::take()?;
    if crate::migrate::busy() {
        return Err("the partition table is being migrated, try again later".into());
    }
    let (Some(part), Some((offset, size))) = (flashmap::defs(), flashmap::partition()) else {
        return Err(
            "no definitions partition (old partition table: update the firmware first)".into(),
        );
    };
    let data = match source {
        Source::Server => {
            let trusted = crate::trust::definitions_keys();
            let Some((data, report)) = openebus_image::blob::verify(file, &trusted) else {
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
    if name.is_empty() || name.len() > store::MAX_NAME {
        return Err(format!("invalid type name {name:?}"));
    }
    // the base and the new image must combine
    Library::new(alloc::vec![base(), new]).map_err(|e| e.to_string())?;
    let digest = openebus_image::blob::digest(data);
    let (used, taken) = critical_section::with(|cs| {
        let s = STATE.borrow_ref(cs);
        (s.used.clone(), s.taken.clone())
    });
    let old = used.iter().find(|r| r.header.name == name).cloned();
    if old.as_ref().is_some_and(|r| r.header.digest == digest) {
        return Ok(InstallOutcome::Unchanged { name });
    }
    let slot = store::slot_for(&used, &name).ok_or("no free slot (32 device types)")?;
    let len = data.len() as u32;
    let sectors = store::sectors_for(len);
    let at = store::place(&taken, size, sectors).ok_or_else(|| {
        format!(
            "not enough space: {} KB needed, {} KB free (restart to free the space of removed definitions)",
            u32::from(sectors) * 4,
            free_bytes() / 1024
        )
    })?;
    let header = Header {
        slot,
        sectors,
        format: FORMAT,
        len,
        seq: store::next_seq(&taken),
        digest,
        name: name.clone(),
    };
    info!("defs: installing {name} into slot {slot}: {len} bytes at {at:#x}");
    let start = offset + at;
    let end = start + u32::from(sectors) * store::SECTOR;
    let mut sector = start;
    while sector < end {
        flash()
            .erase(sector, sector + store::SECTOR)
            .map_err(|e| format!("erase failed: {e:?}"))?;
        sector += store::SECTOR;
        embassy_time::Timer::after_millis(1).await;
    }
    flash()
        .write_nor(start, &header.encode())
        .map_err(|e| format!("header write failed: {e:?}"))?;
    // a sector at a time, the last one padded to whole words
    let mut buf = Vec::with_capacity(store::SECTOR as usize);
    for (i, chunk) in data.chunks(store::SECTOR as usize).enumerate() {
        buf.clear();
        buf.extend_from_slice(chunk);
        while !buf.len().is_multiple_of(4) {
            buf.push(0xff);
        }
        let to = start + HEADER_LEN + (i as u32) * store::SECTOR;
        flash()
            .write_nor(to, &buf)
            .map_err(|e| format!("flash write failed: {e:?}"))?;
        embassy_time::Timer::after_millis(1).await;
    }
    flashmap::invalidate();
    let record = Record {
        offset: at,
        header,
        state: store::State::Complete,
    };
    let at_bytes = (at + HEADER_LEN) as usize;
    if part.get(at_bytes..at_bytes + data.len()) != Some(data) || image(part, &record).is_none() {
        return Err("the written definition does not read back".into());
    }
    flash()
        .write_nor(start + O_COMPLETE, &[0; 4])
        .map_err(|e| format!("write failed: {e:?}"))?;
    flashmap::invalidate();
    if let Some(old) = &old {
        mark_obsolete(offset, old);
    }
    critical_section::with(|cs| {
        let mut s = STATE.borrow_ref_mut(cs);
        s.used.retain(|r| r.header.name != name);
        s.used.push(record.clone());
        ebus_decode::sort::sort_by_key(&mut s.used, |r| r.header.slot);
        s.taken.push(record);
    });
    rebuild();
    crate::values::library_changed();
    let bytes = u32::from(sectors) * store::SECTOR;
    info!("defs: {name} installed ({bytes} bytes)");
    Ok(InstallOutcome::Installed { name, bytes })
}

fn mark_obsolete(offset: u32, r: &Record) {
    if let Err(e) = flash().write_nor(offset + r.offset + O_OBSOLETE, &[0; 4]) {
        warn!("defs: marking {} obsolete failed: {e:?}", r.header.name);
    }
    flashmap::invalidate();
}

/// Removes type `name` (its space is free after the next restart).
pub fn remove(name: &str) -> Result<(), String> {
    let _busy = Busy::take()?;
    let Some((offset, _)) = flashmap::partition() else {
        return Err("no definitions partition".into());
    };
    let old = critical_section::with(|cs| {
        let mut s = STATE.borrow_ref_mut(cs);
        let i = s.used.iter().position(|r| r.header.name == name)?;
        Some(s.used.remove(i))
    })
    .ok_or_else(|| format!("{name} is not installed"))?;
    rebuild();
    crate::values::library_changed();
    mark_obsolete(offset, &old);
    info!("defs: {name} removed");
    Ok(())
}

/// Marks every installed definition obsolete (factory reset): they are
/// erased at the next boot, and used until then.
pub fn forget_all() {
    let Some((offset, _)) = flashmap::partition() else {
        return;
    };
    let used = critical_section::with(|cs| STATE.borrow_ref(cs).used.clone());
    for r in &used {
        mark_obsolete(offset, r);
    }
}

// ---------------------------------------------------------------------------
// Downloads and status

/// The last download problem per type (cleared when it is installed).
static PROBLEMS: Mutex<RefCell<Vec<(String, String)>>> = Mutex::new(RefCell::new(Vec::new()));

fn set_problem(name: &str, problem: Option<&str>) {
    critical_section::with(|cs| {
        let mut p = PROBLEMS.borrow_ref_mut(cs);
        p.retain(|(n, _)| n != name);
        if let Some(problem) = problem {
            p.push((name.to_string(), problem.to_string()));
        }
    });
}

/// Downloads of `types` failed.
pub fn download_failed(types: &[String], why: &str) {
    for t in types {
        set_problem(t, Some(why));
    }
}

/// Installs a file the update task fetched for type `name`.
pub async fn install_downloaded(name: &str, file: &[u8]) {
    let result = match install(file, Source::Server).await {
        Ok(
            InstallOutcome::Installed { name: got, .. } | InstallOutcome::Unchanged { name: got },
        ) if got != name => Err(format!("the server sent {got} instead")),
        Ok(_) => Ok(()),
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => set_problem(name, None),
        Err(e) => {
            warn!("defs: {name}: {e}");
            set_problem(name, Some(&e));
        }
    }
}

/// Bound device types that are neither installed nor failed for good: what
/// the update task fetches.
pub fn missing() -> Vec<String> {
    crate::values::missing_types()
        .into_iter()
        .filter(|t| openebus_device::defs::valid_type_name(t))
        .collect()
}

/// After new bindings: fetches the missing definitions now (else the update
/// task tries again later).
pub fn request_missing() {
    let missing = missing();
    if missing.is_empty() {
        return;
    }
    if let Err(e) = crate::updates::definitions_now(missing) {
        info!("defs: download not started now ({e:?}), later");
    }
}

/// `GET /api/definitions`.
pub fn status_json() -> String {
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
    let problems = critical_section::with(|cs| PROBLEMS.borrow_ref(cs).clone());
    let status = Status {
        available: flashmap::defs().is_some(),
        installed: installed(),
        missing: crate::values::missing_types(),
        problems: problems
            .iter()
            .map(|(n, e)| Problem { name: n, error: e })
            .collect(),
        free: free_bytes(),
        size: flashmap::partition().map_or(0, |(_, s)| s),
    };
    serde_json::to_string(&status).unwrap_or_default()
}

/// The types the update server offers (its `index.json`) and the uptime
/// (seconds) when they were fetched; `None` until the first fetch.
type Catalog = Option<(u64, Vec<CatalogEntry>)>;
static CATALOG: Mutex<RefCell<Catalog>> = Mutex::new(RefCell::new(None));

/// How long a fetched catalog is used before `GET /api/library` asks again.
pub const CATALOG_MAX_AGE_SECS: u64 = 6 * 3600;

/// Stores the catalog the update server offers.
pub fn set_catalog(types: Vec<CatalogEntry>) {
    let now = embassy_time::Instant::now().as_secs();
    critical_section::with(|cs| *CATALOG.borrow_ref_mut(cs) = Some((now, types)));
}

/// Uptime (seconds) of the last failed fetch of the catalog.
static CATALOG_FAILED: Mutex<core::cell::Cell<Option<u64>>> =
    Mutex::new(core::cell::Cell::new(None));

/// After a failed fetch, the next one waits this long.
const CATALOG_RETRY_SECS: u64 = 300;

/// The catalog could not be fetched (asked again after a while).
pub fn catalog_failed() {
    let now = embassy_time::Instant::now().as_secs();
    critical_section::with(|cs| CATALOG_FAILED.borrow(cs).set(Some(now)));
}

/// Whether the catalog should be fetched: missing or older than
/// [`CATALOG_MAX_AGE_SECS`], and no fetch failed in the last minutes.
pub fn catalog_stale() -> bool {
    let now = embassy_time::Instant::now().as_secs();
    critical_section::with(|cs| {
        let failed_recently = CATALOG_FAILED
            .borrow(cs)
            .get()
            .is_some_and(|at| now.saturating_sub(at) < CATALOG_RETRY_SECS);
        !failed_recently
            && CATALOG
                .borrow_ref(cs)
                .as_ref()
                .is_none_or(|(at, _)| now.saturating_sub(*at) > CATALOG_MAX_AGE_SECS)
    })
}

/// `GET /api/library`: the device types the update server offers
/// (installed or not) and installed types not among them, with
/// `installed`; `catalog` is false while the server's list is unknown (no
/// server, not reachable yet).
pub fn library_json() -> String {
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
    let lib = library();
    let catalog =
        critical_section::with(|cs| CATALOG.borrow_ref(cs).as_ref().map(|(_, c)| c.clone()));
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
