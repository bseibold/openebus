//! Secure Boot eFuses of the chip, **read only**.
//!
//! This module reads raw eFuse words through esp-hal's read API
//! (`esp_hal::efuse::read_field_le` / `read_bit`, behind the `unstable`
//! feature of esp-hal, which the firmware already enables). Nothing in the
//! firmware writes or burns eFuses: Secure Boot, key digests and the
//! anti-rollback counter are set up by the user with `espefuse`, never by
//! the firmware. What the values mean is decided in
//! `openebus_device::secureboot`, tested on the host.

use esp_hal::efuse::{
    BLOCK_KEY0, BLOCK_KEY1, BLOCK_KEY2, BLOCK_KEY3, BLOCK_KEY4, BLOCK_KEY5, DIS_DOWNLOAD_MODE,
    DIS_PAD_JTAG, DIS_USB_JTAG, ENABLE_SECURITY_DOWNLOAD, KEY_PURPOSE_0, KEY_PURPOSE_1,
    KEY_PURPOSE_2, KEY_PURPOSE_3, KEY_PURPOSE_4, KEY_PURPOSE_5, RD_DIS, SECURE_BOOT_EN,
    SECURE_BOOT_KEY_REVOKE0, SECURE_BOOT_KEY_REVOKE1, SECURE_BOOT_KEY_REVOKE2, SECURE_VERSION,
    SOFT_DIS_JTAG, read_bit, read_field_le,
};
use log::{info, warn};
use openebus_device::secureboot::{RawEfuse, SecureBootState};

/// Reads the raw eFuse values.
pub fn read_raw() -> RawEfuse {
    let rd_dis: u8 = read_field_le(RD_DIS);
    let purpose = |f| read_field_le::<u8>(f);
    RawEfuse {
        secure_boot_en: read_bit(SECURE_BOOT_EN),
        key_revoke: [
            read_bit(SECURE_BOOT_KEY_REVOKE0),
            read_bit(SECURE_BOOT_KEY_REVOKE1),
            read_bit(SECURE_BOOT_KEY_REVOKE2),
        ],
        key_purpose: [
            purpose(KEY_PURPOSE_0),
            purpose(KEY_PURPOSE_1),
            purpose(KEY_PURPOSE_2),
            purpose(KEY_PURPOSE_3),
            purpose(KEY_PURPOSE_4),
            purpose(KEY_PURPOSE_5),
        ],
        key_read_protected: core::array::from_fn(|i| rd_dis >> i & 1 != 0),
        key_blocks: [
            read_field_le(BLOCK_KEY0),
            read_field_le(BLOCK_KEY1),
            read_field_le(BLOCK_KEY2),
            read_field_le(BLOCK_KEY3),
            read_field_le(BLOCK_KEY4),
            read_field_le(BLOCK_KEY5),
        ],
        secure_version_bits: read_field_le::<u16>(SECURE_VERSION) as u32,
        dis_download_mode: read_bit(DIS_DOWNLOAD_MODE),
        enable_security_download: read_bit(ENABLE_SECURITY_DOWNLOAD),
        dis_pad_jtag: read_bit(DIS_PAD_JTAG),
        dis_usb_jtag: read_bit(DIS_USB_JTAG),
        soft_dis_jtag: read_field_le::<u8>(SOFT_DIS_JTAG),
    }
}

/// The Secure Boot state of the chip.
pub fn state() -> SecureBootState {
    SecureBootState::from_raw(&read_raw())
}

/// The state if the chip enforces Secure Boot (for the OTA policy).
pub fn enforced() -> Option<SecureBootState> {
    Some(state()).filter(|s| s.enabled)
}

/// Logs the state once at boot.
pub fn log_state() {
    let state = state();
    let summary = state.summary(
        &crate::image::TRUSTED_KEYS,
        &crate::image::TRUSTED_KEY_NAMES,
    );
    info!(
        "Secure Boot: {summary}, eFuse secure version {}",
        state.secure_version
    );
    if state.enabled && state.dis_download_mode {
        info!("Secure Boot: ROM download mode disabled");
    }
    if let Some(warning) = state.warning() {
        warn!("{warning}");
    }
}
