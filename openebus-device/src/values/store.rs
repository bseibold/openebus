//! The state of the decoded values of a device: the bindings of device
//! types to addresses (saved in the settings), the latest values, and the
//! operations on them; the logic is [`super`], the library comes from the
//! device's [`defs::Store`].
//!
//! The bindings are saved as JSON ([`Key::Devices`]). Without bindings only
//! the general definitions apply (standard eBUS messages). A binding may
//! name a type of the catalog that is not installed yet: the device decodes
//! without a type until its definition is installed
//! ([`Store::library_changed`]).

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use log::{info, warn};
use openebus_api::TelegramMsg;

use super::{DeviceSetting, DevicesError, Values};
use crate::defs;
use crate::hal::{Clock, Key, Storage};

/// A `RefCell` shared by the tasks of one executor.
struct TaskCell<T>(RefCell<T>);

// SAFETY: see [`Store`]: the cell is used only from tasks of one
// (thread-mode) executor, and borrowed only for synchronous closures, so no
// two borrows overlap (a task cannot be suspended inside one, and nothing
// else touches the cell).
unsafe impl<T> Sync for TaskCell<T> {}

/// Why new bindings were not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetError {
    Invalid(DevicesError),
    Storage,
}

/// The values and bindings of a device: const-constructible, so the firmware
/// keeps it in a `static`.
///
/// Used only by tasks of one executor (on the adapter: the main executor:
/// decoder, HTTP, MQTT, startup; on the host: the simulator's thread), never
/// in an interrupt or by the bus executor, so it needs no critical section:
/// one would switch off every interrupt while a telegram is decoded or a
/// value turned into JSON, and hold off the bus interrupt that sends the
/// arbitration address (its timing allows about 130 µs).
pub struct Store {
    /// `None` until first used.
    values: TaskCell<Option<Values<'static>>>,
    /// The bindings as the user set them (with types not installed yet).
    settings: TaskCell<Vec<DeviceSetting>>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub const fn new() -> Self {
        Self {
            values: TaskCell(RefCell::new(None)),
            settings: TaskCell(RefCell::new(Vec::new())),
        }
    }

    /// Runs `f` with the values (created empty if not loaded).
    pub fn with<R>(&self, defs: &defs::Store, f: impl FnOnce(&mut Values<'static>) -> R) -> R {
        let mut values = self.values.0.borrow_mut();
        f(values.get_or_insert_with(|| Values::new(defs.library(), Vec::new())))
    }

    /// A type a device may be bound to: installed, or a valid type name (it
    /// is downloaded from the update server; a type the server does not
    /// have shows as a problem in `GET /api/definitions`).
    fn known(defs: &defs::Store, name: &str) -> bool {
        defs.is_installed(name) || defs::valid_type_name(name)
    }

    fn bind(
        defs: &defs::Store,
        settings: &[DeviceSetting],
    ) -> Result<Vec<ebus_decode::table::Device>, DevicesError> {
        super::bind_known(defs.library(), settings, |t| Self::known(defs, t))
    }

    /// The library changed (definition installed or removed): the devices
    /// are bound again and the values start empty (they point into the old
    /// library).
    pub fn library_changed(&self, defs: &defs::Store) {
        let settings = self.settings.0.borrow().clone();
        let devices = Self::bind(defs, &settings).unwrap_or_else(|e| {
            warn!("values: devices refused by the new library ({e})");
            Vec::new()
        });
        *self.values.0.borrow_mut() = Some(Values::new(defs.library(), devices));
    }

    /// Types bound to devices but not installed.
    pub fn missing_types(&self, defs: &defs::Store) -> Vec<String> {
        let mut out: Vec<String> = self
            .settings
            .0
            .borrow()
            .iter()
            .filter_map(|s| s.device_type.clone())
            .filter(|t| !defs.is_installed(t))
            .collect();
        ebus_decode::sort::sort(&mut out);
        out.dedup();
        out
    }

    /// Loads the device bindings from the settings.
    pub async fn load(&self, hal: &impl Storage, defs: &defs::Store) {
        let Some(json) = hal.get_str(Key::Devices).await else {
            return;
        };
        let settings: Vec<DeviceSetting> = match serde_json::from_str(&json) {
            Ok(s) => s,
            Err(e) => {
                warn!("values: saved devices unreadable ({e}), ignored");
                return;
            }
        };
        match Self::bind(defs, &settings) {
            Ok(devices) => {
                info!("values: {} devices bound", devices.len());
                *self.settings.0.borrow_mut() = settings;
                self.with(defs, |v| v.set_devices(devices));
            }
            Err(e) => warn!("values: saved devices refused ({e}), ignored"),
        }
    }

    /// The current bindings.
    pub fn settings(&self) -> Vec<DeviceSetting> {
        self.settings.0.borrow().clone()
    }

    /// Binds devices to addresses, saves them, and empties the values. The
    /// caller fetches missing definitions after it.
    pub async fn set(
        &self,
        hal: &impl Storage,
        defs: &defs::Store,
        settings: &[DeviceSetting],
    ) -> Result<(), SetError> {
        let devices = Self::bind(defs, settings).map_err(SetError::Invalid)?;
        let json = serde_json::to_string(settings).map_err(|_| SetError::Storage)?;
        hal.set_str(Key::Devices, json.as_str())
            .await
            .map_err(|_| SetError::Storage)?;
        info!("values: {} devices bound", devices.len());
        *self.settings.0.borrow_mut() = settings.to_vec();
        self.with(defs, |v| v.set_devices(devices));
        Ok(())
    }

    /// JSON before the values (see [`super::values_head_json`]).
    pub fn head_json(&self, defs: &defs::Store, language: &str) -> String {
        self.with(defs, |v| super::values_head_json(v, language))
    }

    /// JSON of value `index`, `None` past the end.
    pub fn value_json(
        &self,
        hal: &impl Clock,
        defs: &defs::Store,
        index: usize,
        language: &str,
    ) -> Option<String> {
        let now = now_s(hal);
        self.with(defs, |v| v.value_json(index, language, now))
    }

    /// Decodes a telegram of the bus (at `now_s`, seconds since boot) and
    /// stores its values; telegrams nobody answered or the bus rejected are
    /// skipped. Whether a definition matched.
    pub fn on_telegram(&self, defs: &defs::Store, t: &TelegramMsg, now_s: u32) -> bool {
        if t.unanswered || t.rejected {
            return false;
        }
        let frame = ebus_decode::Frame {
            src: t.src.0,
            dst: t.dst.0,
            pb: t.pb.0,
            sb: t.sb.0,
            data: &t.data.0,
            response: t.response.as_ref().map(|r| r.0.as_slice()),
        };
        self.with(defs, |v| v.on_frame(&frame, now_s).is_some())
    }
}

/// Seconds since boot.
pub fn now_s(hal: &impl Clock) -> u32 {
    (hal.now_ms() / 1000) as u32
}

#[cfg(test)]
mod tests {
    use alloc::vec;
    use embassy_futures::block_on;
    use openebus_api::{Byte, Hex};

    use super::*;
    use crate::defs::Source;
    use crate::defs::fixtures::{base, device_image};
    use crate::hal::mem::Mem;

    fn defs_store(mem: &Mem) -> defs::Store {
        mem.reboot();
        let d = defs::Store::new(base());
        d.init(mem);
        d
    }

    fn install(d: &defs::Store, mem: &Mem, name: &str) {
        let image = device_image(name, "Acme heater");
        block_on(d.install(mem, &[], &image, Source::Upload, || Ok(()))).unwrap();
    }

    fn setting(address: u8, name: &str, t: Option<&str>) -> DeviceSetting {
        DeviceSetting {
            address: Byte(address),
            name: name.into(),
            device_type: t.map(Into::into),
        }
    }

    /// `30 08 50 22 cc 0c 00 / <tenths>`: the outside temperature.
    fn outside(tenths: i16) -> TelegramMsg {
        TelegramMsg {
            ts: 0,
            src: Byte(0x30),
            dst: Byte(0x08),
            pb: Byte(0x50),
            sb: Byte(0x22),
            data: Hex(vec![0xcc, 0x0c, 0x00]),
            response: Some(Hex(tenths.to_le_bytes().to_vec())),
            unanswered: false,
            rejected: false,
        }
    }

    fn values_json(v: &Store, mem: &Mem, d: &defs::Store) -> Vec<serde_json::Value> {
        (0..)
            .map_while(|i| v.value_json(mem, d, i, "en"))
            .map(|j| serde_json::from_str(&j).unwrap())
            .collect()
    }

    #[test]
    fn bindings_are_saved_and_loaded_again() {
        let mem = Mem::new();
        let d = defs_store(&mem);
        install(&d, &mem, "acme/heater");
        let v = Store::new();
        let devices = vec![setting(8, "heatpump", Some("acme/heater"))];
        block_on(v.set(&mem, &d, &devices)).unwrap();
        assert_eq!(v.settings(), devices);
        // the stored text: the JSON the firmware has always saved
        assert_eq!(
            mem.text(Key::Devices).unwrap(),
            r#"[{"address":"08","name":"heatpump","type":"acme/heater"}]"#
        );

        let d = defs_store(&mem);
        let v = Store::new();
        block_on(v.load(&mem, &d));
        assert_eq!(v.settings(), devices);
        // the head ends where the values begin
        let head: serde_json::Value =
            serde_json::from_str(&(v.head_json(&d, "en") + "]}")).unwrap();
        assert_eq!(head["devices"][0]["type"], "acme/heater");
    }

    #[test]
    fn bad_bindings_are_refused_and_not_saved() {
        let mem = Mem::new();
        let d = defs_store(&mem);
        let v = Store::new();
        let dup = [setting(8, "a", None), setting(8, "b", None)];
        assert_eq!(
            block_on(v.set(&mem, &d, &dup)),
            Err(SetError::Invalid(DevicesError::Duplicate(8)))
        );
        let bad = [setting(8, "not valid!", None)];
        assert!(matches!(
            block_on(v.set(&mem, &d, &bad)),
            Err(SetError::Invalid(DevicesError::Name(_)))
        ));
        // a type that cannot be a name of the server's
        let unknown = [setting(8, "a", Some("Nonsense"))];
        assert!(matches!(
            block_on(v.set(&mem, &d, &unknown)),
            Err(SetError::Invalid(DevicesError::UnknownType(_)))
        ));
        assert!(mem.text(Key::Devices).is_none());
        assert!(v.settings().is_empty());
        mem.fail_writes.set(true);
        assert_eq!(
            block_on(v.set(&mem, &d, &[setting(8, "a", None)])),
            Err(SetError::Storage)
        );
        assert!(v.settings().is_empty());
    }

    #[test]
    fn unreadable_saved_bindings_are_ignored() {
        let mem = Mem::new();
        let d = defs_store(&mem);
        let v = Store::new();
        mem.put_str(Key::Devices, "not json");
        block_on(v.load(&mem, &d));
        assert!(v.settings().is_empty());
        // refused by the library: ignored as a whole
        mem.put_str(Key::Devices, r#"[{"address":"08","name":"x y"}]"#);
        block_on(v.load(&mem, &d));
        assert!(v.settings().is_empty());
    }

    #[test]
    fn a_type_not_installed_yet_binds_without_type_until_it_is() {
        let mem = Mem::new();
        let d = defs_store(&mem);
        let v = Store::new();
        let devices = vec![setting(8, "heatpump", Some("acme/heater"))];
        block_on(v.set(&mem, &d, &devices)).unwrap();
        assert_eq!(v.missing_types(&d), ["acme/heater"]);
        // the settings keep the type, the device decodes without it
        assert!(!v.on_telegram(&d, &outside(83), 1));
        assert!(values_json(&v, &mem, &d).is_empty());

        install(&d, &mem, "acme/heater");
        v.library_changed(&d);
        assert!(v.missing_types(&d).is_empty());
        assert!(v.on_telegram(&d, &outside(83), 1));
        let values = values_json(&v, &mem, &d);
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["name"], "outside_temp");
        assert_eq!(values[0]["device"], "heatpump");
    }

    #[test]
    fn removing_the_definition_unbinds_the_type_but_keeps_the_binding() {
        let mem = Mem::new();
        let d = defs_store(&mem);
        install(&d, &mem, "acme/heater");
        let v = Store::new();
        let devices = vec![setting(8, "heatpump", Some("acme/heater"))];
        block_on(v.set(&mem, &d, &devices)).unwrap();
        assert!(v.on_telegram(&d, &outside(83), 1));
        d.remove(&mem, "acme/heater").unwrap();
        v.library_changed(&d);
        // the values start empty
        assert!(values_json(&v, &mem, &d).is_empty());
        assert_eq!(v.settings(), devices);
        assert_eq!(v.missing_types(&d), ["acme/heater"]);
        assert!(!v.on_telegram(&d, &outside(83), 2));
    }

    #[test]
    fn telegrams_update_values_and_unanswered_ones_are_skipped() {
        let mem = Mem::new();
        let d = defs_store(&mem);
        install(&d, &mem, "acme/heater");
        let v = Store::new();
        block_on(v.set(&mem, &d, &[setting(8, "hp", Some("acme/heater"))])).unwrap();
        assert!(v.on_telegram(&d, &outside(83), 10));
        assert!(v.on_telegram(&d, &outside(91), 12));
        let values = values_json(&v, &mem, &d);
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["value"], 9.1);
        let mut t = outside(50);
        t.unanswered = true;
        assert!(!v.on_telegram(&d, &t, 13));
        let mut t = outside(50);
        t.rejected = true;
        assert!(!v.on_telegram(&d, &t, 13));
        assert_eq!(values_json(&v, &mem, &d)[0]["value"], 9.1);
        // past the end
        assert!(v.value_json(&mem, &d, 1, "en").is_none());
    }
}
