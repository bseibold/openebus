//! Device definitions: installing, listing and removing them, binding a
//! device at a bus address to a type, and the values the telegrams of that
//! device decode to.

use openebus_device::defs::InstallOutcome;
use openebus_device::server::{Platform, SaveError};
use openebus_device::testkit::{
    Signer, TestDevice, definition, definition_titled, device, signed_definition,
};
use openebus_device::values::DevicesError;
use serde_json::{Value, json};

const OUTSIDE_TEMP: &str = "30 08 50 22 cc0c00 / 5300";
const WATER_TEMP: &str = "30 08 50 22 cc0e00 / f401";

fn install(td: &TestDevice, file: &[u8]) -> Result<InstallOutcome, String> {
    td.call(|p| p.install_definition(file))
}

fn bind_heatpump(td: &TestDevice) {
    let devices = [device("heatpump", 0x08, Some("wolf/cha"))];
    td.call(|p| p.set_devices(&devices)).unwrap();
}

fn status(td: &TestDevice) -> Value {
    serde_json::from_str(&td.platform().definitions_json()).unwrap()
}

fn installed(td: &TestDevice) -> Vec<String> {
    status(td)["installed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect()
}

fn free(td: &TestDevice) -> u64 {
    status(td)["free"].as_u64().unwrap()
}

/// The decoded value `name` of the first device, if any.
fn value(td: &TestDevice, name: &str) -> Option<Value> {
    td.values_json()["values"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == name)
        .cloned()
}

#[test]
fn a_new_adapter_has_only_the_general_definitions() {
    let td = TestDevice::new();
    let s = status(&td);
    assert_eq!(s["available"], true);
    assert_eq!(s["installed"], json!([]));
    assert_eq!(s["free"], s["size"]);
    assert!(td.platform().devices().is_empty());
    let library: Value = serde_json::from_str(&td.platform().library_json()).unwrap();
    assert_eq!(library["types"], json!([]));
}

#[test]
fn a_signed_definition_is_installed_listed_and_part_of_the_library() {
    let td = TestDevice::new();
    let outcome = install(&td, &signed_definition("wolf/cha", Signer::Trusted)).unwrap();
    assert!(matches!(
        outcome,
        InstallOutcome::Installed { ref name, bytes } if name == "wolf/cha" && bytes >= 4096
    ));

    let s = status(&td);
    let list = s["installed"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["name"], "wolf/cha");
    assert_eq!(list[0]["title"], "Wolf CHA");
    assert!(s["free"].as_u64().unwrap() < s["size"].as_u64().unwrap());
    let library: Value = serde_json::from_str(&td.platform().library_json()).unwrap();
    assert_eq!(library["types"][0]["name"], "wolf/cha");
    assert_eq!(library["types"][0]["installed"], true);
}

#[test]
fn an_upload_needs_no_signature_the_user_chose_the_file() {
    for file in [
        definition("wolf/cha"),
        signed_definition("wolf/cha", Signer::Trusted),
        signed_definition("wolf/cha", Signer::Other),
    ] {
        let td = TestDevice::new();
        install(&td, &file).unwrap();
        assert_eq!(installed(&td), ["wolf/cha"]);
    }
}

#[test]
fn a_device_bound_to_a_type_decodes_the_telegrams_of_its_address() {
    let td = TestDevice::new();
    install(&td, &definition("wolf/cha")).unwrap();
    bind_heatpump(&td);
    assert_eq!(
        td.platform().devices(),
        [device("heatpump", 0x08, Some("wolf/cha"))]
    );
    assert!(value(&td, "outside_temp").is_none(), "nothing seen yet");

    td.telegram(OUTSIDE_TEMP);
    td.telegram(WATER_TEMP);
    let outside = value(&td, "outside_temp").unwrap();
    assert_eq!(outside["value"].as_f64(), Some(8.3));
    assert_eq!(outside["unit"], "°C");
    assert_eq!(outside["device"], "heatpump");
    assert_eq!(outside["category"], "outside");
    assert_eq!(
        value(&td, "water_temp").unwrap()["value"].as_f64(),
        Some(50.0)
    );
}

#[test]
fn a_later_telegram_replaces_the_value() {
    let td = TestDevice::new();
    install(&td, &definition("wolf/cha")).unwrap();
    bind_heatpump(&td);
    td.telegram("30 08 50 22 cc0d00 / 2c01");
    td.telegram("30 08 50 22 cc0d00 / 2d01");
    assert_eq!(
        value(&td, "flow_temp").unwrap()["value"].as_f64(),
        Some(30.1)
    );
}

#[test]
fn telegrams_of_an_address_that_is_not_bound_decode_to_nothing() {
    let td = TestDevice::new();
    install(&td, &definition("wolf/cha")).unwrap();
    bind_heatpump(&td);
    td.telegram("30 09 50 22 cc0c00 / 5300");
    assert!(value(&td, "outside_temp").is_none());
}

#[test]
fn a_device_may_be_bound_before_its_definition_is_there_and_decodes_after_the_install() {
    let td = TestDevice::new();
    bind_heatpump(&td);
    assert_eq!(status(&td)["missing"], json!(["wolf/cha"]));
    td.telegram(OUTSIDE_TEMP);
    assert!(value(&td, "outside_temp").is_none());

    install(&td, &definition("wolf/cha")).unwrap();
    assert_eq!(status(&td)["missing"], json!([]));
    td.telegram(OUTSIDE_TEMP);
    assert!(
        value(&td, "outside_temp").is_some(),
        "the binding found its type"
    );
}

#[test]
fn bindings_and_definitions_are_kept_over_a_reboot() {
    let mut td = TestDevice::new();
    install(&td, &signed_definition("wolf/cha", Signer::Trusted)).unwrap();
    bind_heatpump(&td);
    let before = status(&td);

    td.reboot();
    let after = status(&td);
    assert_eq!(after["installed"], before["installed"]);
    assert_eq!(after["free"], before["free"]);
    assert_eq!(after["missing"], json!([]));
    assert_eq!(td.platform().devices().len(), 1);
    // the library is rebuilt from the partition: the values decode again
    td.telegram(OUTSIDE_TEMP);
    assert!(value(&td, "outside_temp").is_some());
}

#[test]
fn bad_bindings_are_refused_and_change_nothing() {
    let td = TestDevice::new();
    let bad_name = [device("a b", 8, None)];
    assert_eq!(
        td.call(|p| p.set_devices(&bad_name)),
        Err(SaveError::Invalid(DevicesError::Name("a b".into())))
    );
    let twice = [device("a", 8, None), device("b", 8, None)];
    assert_eq!(
        td.call(|p| p.set_devices(&twice)),
        Err(SaveError::Invalid(DevicesError::Duplicate(8)))
    );
    let bad_type = [device("a", 8, Some("Not A Type"))];
    assert!(matches!(
        td.call(|p| p.set_devices(&bad_type)),
        Err(SaveError::Invalid(_))
    ));
    assert!(td.platform().devices().is_empty());
}

#[test]
fn a_binding_that_cannot_be_stored_is_reported() {
    let td = TestDevice::new();
    td.set_storage_failing(true);
    let devices = [device("heatpump", 8, None)];
    assert_eq!(
        td.call(|p| p.set_devices(&devices)),
        Err(SaveError::Storage)
    );
}

#[test]
fn a_removed_definition_is_gone_at_once_but_its_space_is_free_only_after_a_reboot() {
    let mut td = TestDevice::new();
    let empty = free(&td);
    install(&td, &definition("wolf/cha")).unwrap();
    bind_heatpump(&td);
    let used = free(&td);
    assert!(used < empty);

    td.platform().remove_definition("wolf/cha").unwrap();
    assert!(installed(&td).is_empty());
    assert_eq!(
        status(&td)["missing"],
        json!(["wolf/cha"]),
        "the binding stays"
    );
    td.telegram(OUTSIDE_TEMP);
    assert!(value(&td, "outside_temp").is_none());
    // the record is on flash until the restart: it may still be read
    assert_eq!(free(&td), used);
    assert!(td.platform().remove_definition("wolf/cha").is_err());

    td.reboot();
    assert!(installed(&td).is_empty());
    assert_eq!(free(&td), empty, "erased at boot");
    assert_eq!(td.platform().devices().len(), 1);
}

#[test]
fn nothing_is_installed_while_the_partition_table_is_migrated() {
    let td = TestDevice::new();
    td.set_migrating(true);
    let refused = install(&td, &definition("wolf/cha"));
    assert_eq!(
        refused.unwrap_err(),
        "the partition table is being migrated, try again later"
    );
    assert!(installed(&td).is_empty());
    td.set_migrating(false);
    assert!(install(&td, &definition("wolf/cha")).is_ok());
}

#[test]
fn a_file_that_is_no_definition_is_refused() {
    let td = TestDevice::new();
    let good = definition("wolf/cha");
    let mut corrupted = good.clone();
    let at = corrupted.len() / 2;
    corrupted[at..at + 64].fill(0xa5);
    for file in [
        b"not a definition".to_vec(),
        Vec::new(),
        good[..good.len() / 2].to_vec(),
        corrupted,
    ] {
        assert!(install(&td, &file).is_err());
    }
    assert!(installed(&td).is_empty());
    assert_eq!(free(&td), status(&td)["size"].as_u64().unwrap());
}

#[test]
fn installing_the_same_file_again_changes_nothing() {
    let td = TestDevice::new();
    install(&td, &definition("wolf/cha")).unwrap();
    let used = free(&td);
    let again = install(&td, &signed_definition("wolf/cha", Signer::Trusted)).unwrap();
    assert_eq!(
        again,
        InstallOutcome::Unchanged {
            name: "wolf/cha".into()
        },
        "the same definition, signed or not"
    );
    assert_eq!(free(&td), used);
}

#[test]
fn a_new_version_replaces_the_installed_one() {
    let mut td = TestDevice::new();
    install(&td, &definition("wolf/cha")).unwrap();
    bind_heatpump(&td);
    let second = definition_titled("Wolf CHA, second edition");
    let outcome = install(&td, &second).unwrap();
    assert!(matches!(outcome, InstallOutcome::Installed { .. }));

    let s = status(&td);
    assert_eq!(s["installed"].as_array().unwrap().len(), 1);
    assert_eq!(s["installed"][0]["title"], "Wolf CHA, second edition");
    // the binding follows the new library
    td.telegram(OUTSIDE_TEMP);
    assert!(value(&td, "outside_temp").is_some());

    // the old record is erased at the next boot: what is left is what one
    // device with only the new version holds
    td.reboot();
    assert_eq!(installed(&td), ["wolf/cha"]);
    let fresh = TestDevice::new();
    install(&fresh, &second).unwrap();
    assert_eq!(
        td.mem().defs_used_sectors(),
        fresh.mem().defs_used_sectors()
    );
}
