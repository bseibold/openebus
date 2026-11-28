//! Rollback of a firmware that does not work: the decisions.
//!
//! The ESP-IDF bootloader the adapter ships with does not roll back (no
//! `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE`): it boots the `otadata` entry with
//! the highest sequence number, whatever its state, and a firmware that hangs
//! before it confirms itself is reset by the watchdog and booted again, for
//! ever. So the firmware rolls back by itself. This module holds the state
//! machine; the firmware (`firmware/src/rollback.rs`) reads and writes the
//! flash and RTC RAM.
//!
//! The trial lives in the `ota_state` of the booted slot's `otadata` entry,
//! which survives any reset and power loss:
//!
//! 1. An update is activated as `New` (the `Ota::finish(true)` of esp-hal-ota).
//! 2. The first boot ([`boot_action`]) finds `New`, writes `PendingVerify`
//!    ([`BootAction::StartTrial`]) and runs the trial ([`evaluate`]).
//! 3. The trial ends with `Valid` (confirmed), or with a rollback: the other
//!    slot is made the boot partition again and the chip restarts.
//! 4. Any boot that finds `PendingVerify` again (watchdog reset, panic, power
//!    loss or a restart during the trial) never reached the confirmation:
//!    roll back ([`BootAction::RollBack`]).
//!
//! Not in `otadata` (an erased `otadata` after USB flashing, a `Valid` or
//! `Undefined` state): no trial, the firmware is simply the boot firmware.
//!
//! What the adapter looked like before the update (WiFi connected, eBUS
//! signal seen) is kept across the restart in a small [`Record`] in RTC RAM
//! (survives software and watchdog resets, not a power loss). The trial
//! confirms only if what was there before is there again ([`evaluate`]).

use alloc::vec::Vec;

use serde::Serialize;

use crate::image::{Slot, image_size};

/// Uptime after which a trial image may be confirmed.
pub const CONFIRM_AFTER_SECS: u64 = 60;
/// Uptime at which a trial image that is still not healthy is rolled back
/// (the build can set another one for tests).
pub const DEADLINE_SECS: u64 = 300;

/// The `ota_state` of an `otadata` entry (`esp_ota_img_states_t`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageState {
    /// Activated by an update, not started yet.
    New,
    /// Started, not confirmed.
    PendingVerify,
    Valid,
    Invalid,
    Aborted,
    /// Erased or unknown value: not part of a trial.
    Undefined,
}

/// One `otadata` entry: sequence number (0: invalid entry) and state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub seq: u32,
    pub state: ImageState,
}

/// The `otadata` entry that boots slot `booted` of `count` OTA slots, as
/// `(index 0 or 1 of the entry, state)`. With both entries pointing at it the
/// higher sequence number wins (the first one on a tie), like esp-hal-ota.
/// `None`: no entry maps to the slot, e.g. `otadata` was erased by USB
/// flashing and the bootloader fell back to `ota_0`.
pub fn current_entry(
    entries: [Entry; 2],
    booted: usize,
    count: usize,
) -> Option<(usize, ImageState)> {
    if count == 0 {
        return None;
    }
    let boots = |e: &Entry| e.seq != 0 && (e.seq as usize - 1) % count == booted;
    match (boots(&entries[0]), boots(&entries[1])) {
        (true, true) if entries[1].seq > entries[0].seq => Some((1, entries[1].state)),
        (true, _) => Some((0, entries[0].state)),
        (false, true) => Some((1, entries[1].state)),
        (false, false) => None,
    }
}

/// Why a firmware was rolled back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// It started before and was restarted (watchdog, panic, power loss,
    /// restart) without confirming itself.
    NotConfirmed,
    /// The slot was marked invalid or aborted.
    MarkedInvalid,
    /// No WiFi connection although there was one before the update.
    NoWifi,
    /// No eBUS signal although there was one before the update.
    NoEbus,
    /// Neither of them.
    NoWifiNoEbus,
}

impl Reason {
    /// Text for the status and the log.
    pub fn text(&self) -> &'static str {
        match self {
            Self::NotConfirmed => "restarted before it was confirmed (crash, hang or power loss)",
            Self::MarkedInvalid => "marked invalid",
            Self::NoWifi => "no WiFi connection",
            Self::NoEbus => "no eBUS signal",
            Self::NoWifiNoEbus => "no WiFi connection and no eBUS signal",
        }
    }
}

/// What to do at boot, given the state of the booted slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BootAction {
    /// Not a trial: the firmware is confirmed (or flashed over USB).
    Normal,
    /// First boot of an update: write `PendingVerify`, run the trial.
    StartTrial,
    /// Make the other slot the boot partition again and restart.
    RollBack(Reason),
    /// Must roll back, but the other slot holds no usable image: stay, and
    /// confirm this firmware (never brick).
    NoFallback(Reason),
}

/// The decision at boot. `state` is the state of the booted slot's entry
/// (`None`: no entry), `fallback_ok`: the other slot holds a usable image.
pub fn boot_action(state: Option<ImageState>, fallback_ok: bool) -> BootAction {
    let reason = match state {
        None | Some(ImageState::Valid | ImageState::Undefined) => return BootAction::Normal,
        Some(ImageState::New) => return BootAction::StartTrial,
        Some(ImageState::PendingVerify) => Reason::NotConfirmed,
        Some(ImageState::Invalid | ImageState::Aborted) => Reason::MarkedInvalid,
    };
    if fallback_ok {
        BootAction::RollBack(reason)
    } else {
        BootAction::NoFallback(reason)
    }
}

/// Is `slot` of `slot_size` bytes a usable image to fall back to: a valid
/// app image (header, segments within the slot) with openebus metadata for
/// this `board`? (The signature is not checked: hashing takes seconds, and
/// the image was verified when it was written.) `read(offset, buf)` reads flash.
pub fn fallback_ok<E>(
    slot: Slot,
    board: &str,
    mut read: impl FnMut(u32, &mut [u8]) -> Result<(), E>,
) -> bool {
    let (offset, size) = slot;
    let Some(len) = image_size(offset, &mut read) else {
        return false;
    };
    if len > size {
        return false;
    }
    let mut block = [0u8; openebus_image::BLOCK_SIZE];
    if read(offset + openebus_image::BLOCK_OFFSET as u32, &mut block).is_err() {
        return false;
    }
    openebus_image::Metadata::from_block_bytes(&block).is_ok_and(|m| m.board == board)
}

/// What the adapter looked like: WiFi connected, eBUS signal present.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Health {
    pub wifi: bool,
    pub ebus: bool,
}

/// What was there before an update, saved when the update is activated (in
/// RTC RAM, 20 bytes: it survives the restart and watchdog resets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    /// Index of the slot that was running (the one to roll back to).
    pub previous_slot: u8,
    /// Build time of the new image: the record belongs to this build only.
    pub new_build_time: u64,
    pub health: Health,
}

impl Record {
    /// Size of the encoded record.
    pub const SIZE: usize = 20;
    const MAGIC: [u8; 4] = *b"OERB";
    const VERSION: u8 = 1;

    /// Layout: magic `OERB`, version, flags (bit 0 WiFi, bit 1 eBUS),
    /// previous slot, reserved (0), build time (u64 LE), CRC-32 of the first
    /// 16 bytes (u32 LE).
    pub fn encode(&self) -> [u8; Self::SIZE] {
        let mut b = [0u8; Self::SIZE];
        b[0..4].copy_from_slice(&Self::MAGIC);
        b[4] = Self::VERSION;
        b[5] = u8::from(self.health.wifi) | u8::from(self.health.ebus) << 1;
        b[6] = self.previous_slot;
        b[8..16].copy_from_slice(&self.new_build_time.to_le_bytes());
        let crc = crc32(&b[..16]);
        b[16..20].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// `None` for anything that is not a record written by [`Self::encode`]
    /// (zeroed or garbage RTC RAM after a power loss, a reset during a write).
    pub fn decode(b: &[u8; Self::SIZE]) -> Option<Self> {
        if b[0..4] != Self::MAGIC || b[4] != Self::VERSION {
            return None;
        }
        let crc = u32::from_le_bytes([b[16], b[17], b[18], b[19]]);
        if crc != crc32(&b[..16]) || b[5] > 3 || b[7] != 0 {
            return None;
        }
        Some(Self {
            previous_slot: b[6],
            new_build_time: u64::from_le_bytes(b[8..16].try_into().ok()?),
            health: Health {
                wifi: b[5] & 1 != 0,
                ebus: b[5] & 2 != 0,
            },
        })
    }

    /// What this (just started) build has to show to be confirmed: what was
    /// there before the update. Without a record for this build (power loss,
    /// USB flash, an update by an older firmware) only the time counts.
    pub fn required(record: Option<Self>, own_build_time: u64) -> Health {
        match record {
            Some(r) if r.new_build_time == own_build_time => r.health,
            _ => Health::default(),
        }
    }
}

/// CRC-32 (IEEE, as zlib).
pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// What the trial has seen so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Observed {
    /// Seconds since boot.
    pub uptime_secs: u64,
    /// WiFi was connected (at some time since boot).
    pub wifi_seen: bool,
    /// An eBUS signal was present (at some time since boot).
    pub ebus_seen: bool,
}

/// The times of a trial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    pub confirm_after_secs: u64,
    pub deadline_secs: u64,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            confirm_after_secs: CONFIRM_AFTER_SECS,
            deadline_secs: DEADLINE_SECS,
        }
    }
}

/// What the trial still waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Waiting {
    pub wifi: bool,
    pub ebus: bool,
}

impl Waiting {
    /// `["wifi", "ebus"]` (only what is missing).
    pub fn names(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.wifi {
            v.push("wifi");
        }
        if self.ebus {
            v.push("ebus");
        }
        v
    }
}

/// Result of one evaluation of the trial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Healthy long enough: mark the firmware valid.
    Confirm,
    /// Not yet; `Waiting` is what is still missing (nothing: only the time).
    Wait(Waiting),
    /// The deadline passed and what was there before the update is not back.
    RollBack(Reason),
}

/// Evaluates the trial: confirm after `confirm_after_secs` of uptime once
/// everything in `required` was seen; roll back at `deadline_secs` if not.
pub fn evaluate(policy: &Policy, required: Health, seen: &Observed) -> Verdict {
    let missing = Waiting {
        wifi: required.wifi && !seen.wifi_seen,
        ebus: required.ebus && !seen.ebus_seen,
    };
    if !missing.wifi && !missing.ebus && seen.uptime_secs >= policy.confirm_after_secs {
        return Verdict::Confirm;
    }
    if seen.uptime_secs >= policy.deadline_secs {
        return Verdict::RollBack(match (missing.wifi, missing.ebus) {
            (true, true) => Reason::NoWifiNoEbus,
            (true, false) => Reason::NoWifi,
            (false, true) => Reason::NoEbus,
            // everything there, only the confirm time was set after the deadline
            (false, false) => return Verdict::Confirm,
        });
    }
    Verdict::Wait(missing)
}

// ---------------------------------------------------------------------------
// Status

/// A trial in progress: `firmware.trial` of the status JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrialStatus {
    /// Seconds until the firmware is rolled back unless it is healthy.
    pub deadline_s: u64,
    /// `"wifi"` and/or `"ebus"`: not seen yet (empty: only waiting for the
    /// confirmation time).
    pub waiting_for: Vec<&'static str>,
}

/// The last rollback: `firmware.last_rollback` of the status JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LastRollback {
    /// Build ID (`YYYYMMDD-HHMMSS`) of the firmware that was rolled back.
    pub build: alloc::string::String,
    pub reason: alloc::string::String,
}

/// Trial and last rollback, for the status.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RollbackStatus {
    pub trial: Option<TrialStatus>,
    pub last_rollback: Option<LastRollback>,
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const BOTH: Health = Health {
        wifi: true,
        ebus: true,
    };
    const WIFI: Health = Health {
        wifi: true,
        ebus: false,
    };
    const NONE: Health = Health {
        wifi: false,
        ebus: false,
    };

    fn seen(uptime_secs: u64, wifi_seen: bool, ebus_seen: bool) -> Observed {
        Observed {
            uptime_secs,
            wifi_seen,
            ebus_seen,
        }
    }

    fn entry(seq: u32, state: ImageState) -> Entry {
        Entry { seq, state }
    }

    // --- otadata ---

    #[test]
    fn current_entry_picks_the_entry_of_the_booted_slot() {
        use ImageState::*;
        // seq 1 -> ota_0, seq 2 -> ota_1
        let e = [entry(1, Valid), entry(2, New)];
        assert_eq!(current_entry(e, 1, 2), Some((1, New)));
        assert_eq!(current_entry(e, 0, 2), Some((0, Valid)));
        // both entries for ota_1: the higher seq wins, the first on a tie
        let e = [entry(2, Valid), entry(4, PendingVerify)];
        assert_eq!(current_entry(e, 1, 2), Some((1, PendingVerify)));
        let e = [entry(4, Valid), entry(2, PendingVerify)];
        assert_eq!(current_entry(e, 1, 2), Some((0, Valid)));
        let e = [entry(2, Valid), entry(2, PendingVerify)];
        assert_eq!(current_entry(e, 1, 2), Some((0, Valid)));
    }

    #[test]
    fn current_entry_none_for_erased_otadata() {
        // USB flashing erases otadata: no valid entry (seq 0), the
        // bootloader starts ota_0
        let erased = [entry(0, ImageState::Undefined); 2];
        assert_eq!(current_entry(erased, 0, 2), None);
        assert_eq!(current_entry(erased, 1, 2), None);
        // an entry for the other slot only
        let e = [entry(1, ImageState::Valid), entry(0, ImageState::Undefined)];
        assert_eq!(current_entry(e, 1, 2), None);
        assert_eq!(current_entry(e, 0, 0), None);
    }

    #[test]
    fn boot_actions() {
        use ImageState::*;
        let act = |s, fb| boot_action(s, fb);
        // not a trial: no entry (USB flash), confirmed, undefined
        for ok in [true, false] {
            assert_eq!(act(None, ok), BootAction::Normal);
            assert_eq!(act(Some(Valid), ok), BootAction::Normal);
            assert_eq!(act(Some(Undefined), ok), BootAction::Normal);
            // first boot of an update: a trial, with or without fallback
            assert_eq!(act(Some(New), ok), BootAction::StartTrial);
        }
        // booted before without confirmation: back to the other image
        assert_eq!(
            act(Some(PendingVerify), true),
            BootAction::RollBack(Reason::NotConfirmed)
        );
        assert_eq!(
            act(Some(Invalid), true),
            BootAction::RollBack(Reason::MarkedInvalid)
        );
        assert_eq!(
            act(Some(Aborted), true),
            BootAction::RollBack(Reason::MarkedInvalid)
        );
        // nothing to roll back to: never brick
        assert_eq!(
            act(Some(PendingVerify), false),
            BootAction::NoFallback(Reason::NotConfirmed)
        );
    }

    /// The whole life of an update as a sequence of boots, with power loss
    /// at every point: the state in `otadata` after each step.
    #[test]
    fn power_loss_during_the_trial_rolls_back() {
        use ImageState::*;
        // activated: New -> first boot starts the trial
        let mut state = Some(New);
        assert_eq!(boot_action(state, true), BootAction::StartTrial);
        state = Some(PendingVerify);
        // power loss (or watchdog) after that, at any time before the
        // confirmation: the next boot sees PendingVerify
        assert_eq!(
            boot_action(state, true),
            BootAction::RollBack(Reason::NotConfirmed)
        );
        // after the rollback the boot slot is the old, valid image
        assert_eq!(boot_action(Some(Valid), true), BootAction::Normal);
        // confirmed: later resets are normal boots
        assert_eq!(boot_action(Some(Valid), true), BootAction::Normal);
    }

    #[test]
    fn power_loss_before_the_trial_starts_keeps_the_trial() {
        // the update was activated and power failed before the first boot
        // wrote PendingVerify: still New, a trial without a record
        assert_eq!(
            boot_action(Some(ImageState::New), true),
            BootAction::StartTrial
        );
        assert_eq!(Record::required(None, 7), NONE);
        assert_eq!(
            evaluate(&Policy::default(), NONE, &seen(60, false, false)),
            Verdict::Confirm
        );
    }

    // --- fallback image ---

    fn flash_with(board: &str) -> Vec<u8> {
        let mut image = vec![0u8; 0x1000];
        image[0] = 0xe9;
        image[1] = 1; // one segment
        image[24..28].copy_from_slice(&0x3c00_0000u32.to_le_bytes());
        image[28..32].copy_from_slice(&0x100u32.to_le_bytes());
        let block = openebus_image::Block::new(board, "0.1.0", "release", "abc", 5, 0, 1000);
        let at = openebus_image::BLOCK_OFFSET;
        image[at..at + openebus_image::BLOCK_SIZE].copy_from_slice(block.as_bytes());
        image
    }

    fn read_from(flash: &[u8]) -> impl FnMut(u32, &mut [u8]) -> Result<(), ()> + '_ {
        move |offset, buf| {
            let o = offset as usize;
            match flash.get(o..o + buf.len()) {
                Some(src) => {
                    buf.copy_from_slice(src);
                    Ok(())
                }
                None => Err(()),
            }
        }
    }

    #[test]
    fn fallback_image_checks() {
        let flash = flash_with("ebus-v5");
        assert!(fallback_ok((0, 0x1000), "ebus-v5", read_from(&flash)));
        // another board, slot too small, erased, unreadable
        assert!(!fallback_ok((0, 0x1000), "other", read_from(&flash)));
        assert!(!fallback_ok((0, 0x100), "ebus-v5", read_from(&flash)));
        let erased = vec![0xffu8; 0x1000];
        assert!(!fallback_ok((0, 0x1000), "ebus-v5", read_from(&erased)));
        assert!(!fallback_ok(
            (0x10_000, 0x1000),
            "ebus-v5",
            read_from(&flash)
        ));
        // a valid ESP image without openebus metadata
        let mut plain = flash.clone();
        plain[openebus_image::BLOCK_OFFSET..openebus_image::BLOCK_OFFSET + 8].fill(0);
        assert!(!fallback_ok((0, 0x1000), "ebus-v5", read_from(&plain)));
    }

    // --- record ---

    #[test]
    fn record_round_trip() {
        for health in [
            NONE,
            WIFI,
            BOTH,
            Health {
                wifi: false,
                ebus: true,
            },
        ] {
            let r = Record {
                previous_slot: 1,
                new_build_time: 1_795_853_138,
                health,
            };
            let bytes = r.encode();
            assert_eq!(bytes.len(), Record::SIZE);
            assert_eq!(Record::decode(&bytes), Some(r));
        }
    }

    #[test]
    fn record_rejects_garbage() {
        let r = Record {
            previous_slot: 0,
            new_build_time: 42,
            health: BOTH,
        };
        let good = r.encode();
        // power-on reset: RTC RAM zeroed; or random contents
        assert_eq!(Record::decode(&[0; Record::SIZE]), None);
        assert_eq!(Record::decode(&[0xff; Record::SIZE]), None);
        // any single changed byte (a reset during the write) is detected
        for i in 0..Record::SIZE {
            let mut b = good;
            b[i] ^= 0x10;
            assert_eq!(Record::decode(&b), None, "byte {i}");
        }
        // unknown version, even with a matching crc
        let mut b = good;
        b[4] = 2;
        let crc = crc32(&b[..16]);
        b[16..20].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(Record::decode(&b), None);
    }

    #[test]
    fn crc32_matches_zlib() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn record_applies_to_its_build_only() {
        let r = Record {
            previous_slot: 0,
            new_build_time: 100,
            health: BOTH,
        };
        assert_eq!(Record::required(Some(r), 100), BOTH);
        // a stale record of an earlier update
        assert_eq!(Record::required(Some(r), 101), NONE);
        assert_eq!(Record::required(None, 100), NONE);
    }

    // --- evaluation ---

    #[test]
    fn confirms_after_the_time_when_everything_is_back() {
        let p = Policy::default();
        assert_eq!(
            evaluate(&p, BOTH, &seen(59, true, true)),
            Verdict::Wait(Waiting::default())
        );
        assert_eq!(evaluate(&p, BOTH, &seen(60, true, true)), Verdict::Confirm);
        assert_eq!(evaluate(&p, BOTH, &seen(200, true, true)), Verdict::Confirm);
    }

    #[test]
    fn ebus_present_before_must_be_present_after() {
        let p = Policy::default();
        // wifi up, no signal: wait, then roll back at the deadline
        assert_eq!(
            evaluate(&p, BOTH, &seen(120, true, false)),
            Verdict::Wait(Waiting {
                wifi: false,
                ebus: true
            })
        );
        assert_eq!(
            evaluate(&p, BOTH, &seen(299, true, false)),
            Verdict::Wait(Waiting {
                wifi: false,
                ebus: true
            })
        );
        assert_eq!(
            evaluate(&p, BOTH, &seen(300, true, false)),
            Verdict::RollBack(Reason::NoEbus)
        );
        // the signal shows up late but in time
        assert_eq!(evaluate(&p, BOTH, &seen(250, true, true)), Verdict::Confirm);
    }

    #[test]
    fn no_ebus_before_means_none_needed() {
        let p = Policy::default();
        // the adapter was on a desk without a bus: WiFi is enough
        assert_eq!(evaluate(&p, WIFI, &seen(60, true, false)), Verdict::Confirm);
        assert_eq!(
            evaluate(&p, WIFI, &seen(60, false, false)),
            Verdict::Wait(Waiting {
                wifi: true,
                ebus: false
            })
        );
        assert_eq!(
            evaluate(&p, WIFI, &seen(300, false, false)),
            Verdict::RollBack(Reason::NoWifi)
        );
        // a signal that was not there before does not matter
        assert_eq!(evaluate(&p, WIFI, &seen(60, true, true)), Verdict::Confirm);
    }

    #[test]
    fn wifi_missing_rolls_back() {
        let p = Policy::default();
        assert_eq!(
            evaluate(&p, BOTH, &seen(300, false, true)),
            Verdict::RollBack(Reason::NoWifi)
        );
        assert_eq!(
            evaluate(&p, BOTH, &seen(300, false, false)),
            Verdict::RollBack(Reason::NoWifiNoEbus)
        );
        assert_eq!(
            evaluate(&p, BOTH, &seen(10, false, false)).clone(),
            Verdict::Wait(Waiting {
                wifi: true,
                ebus: true
            })
        );
    }

    #[test]
    fn nothing_required_confirms_on_time() {
        // no record (power loss, USB flash is no trial at all, older
        // firmware): the time only; no WiFi (provisioning) is fine
        let p = Policy::default();
        assert_eq!(
            evaluate(&p, NONE, &seen(30, false, false)),
            Verdict::Wait(Waiting::default())
        );
        assert_eq!(
            evaluate(&p, NONE, &seen(60, false, false)),
            Verdict::Confirm
        );
    }

    #[test]
    fn short_test_policy() {
        let p = Policy {
            confirm_after_secs: 5,
            deadline_secs: 30,
        };
        assert_eq!(evaluate(&p, BOTH, &seen(5, true, true)), Verdict::Confirm);
        assert_eq!(
            evaluate(&p, BOTH, &seen(30, false, false)),
            Verdict::RollBack(Reason::NoWifiNoEbus)
        );
    }

    #[test]
    fn waiting_names() {
        assert!(Waiting::default().names().is_empty());
        assert_eq!(
            Waiting {
                wifi: true,
                ebus: true
            }
            .names(),
            ["wifi", "ebus"]
        );
        assert_eq!(
            Waiting {
                wifi: false,
                ebus: true
            }
            .names(),
            ["ebus"]
        );
    }

    #[test]
    fn status_json() {
        let t = TrialStatus {
            deadline_s: 240,
            waiting_for: vec!["wifi", "ebus"],
        };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"deadline_s":240,"waiting_for":["wifi","ebus"]}"#
        );
        let r = LastRollback {
            build: "20261128-135114".into(),
            reason: Reason::NoWifi.text().into(),
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"build":"20261128-135114","reason":"no WiFi connection"}"#
        );
    }
}
