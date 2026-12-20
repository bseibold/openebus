//! The firmware image of the simulated adapter: what it is running (at
//! first a header only, with the metadata of a made-up build; after an
//! update the image that was installed) and the slot an update goes to.

use openebus_image::{
    APP_DESC_MAGIC, APP_DESC_OFFSET, BLOCK_OFFSET, Block, HEADER_LEN, Metadata,
    SECURE_VERSION_OFFSET,
};

/// The board id of the simulated adapter: manifests and images are for it.
pub const BOARD: &str = "sim";
/// The chip id the images are for (ESP32-C3).
pub const CHIP_ID: u16 = 5;
/// The release channel of the first image.
pub const CHANNEL: &str = "dev";
/// Build time of the first image (Unix seconds): an update must be newer.
pub const BUILD_TIME: u64 = 1_700_000_000;
/// Size of the update slot, as of the firmware's 4 MB layout.
pub const SLOT_SIZE: u32 = 0x1f_0000;

/// The first image: the app descriptor and the metadata block of the
/// simulator's own build, no code.
pub fn initial() -> Vec<u8> {
    let mut image = vec![0u8; HEADER_LEN];
    image[APP_DESC_OFFSET..APP_DESC_OFFSET + 4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
    image[SECURE_VERSION_OFFSET..SECURE_VERSION_OFFSET + 4].copy_from_slice(&0u32.to_le_bytes());
    let block = Block::new(
        BOARD,
        env!("CARGO_PKG_VERSION"),
        CHANNEL,
        "sim",
        CHIP_ID,
        0,
        BUILD_TIME,
    );
    image[BLOCK_OFFSET..HEADER_LEN].copy_from_slice(block.as_bytes());
    image
}

/// The block of `image` (as the firmware compiled it in), for the check of
/// its signature.
pub fn block_of(image: &[u8]) -> Option<Block> {
    let m = Metadata::parse(image).ok()?;
    Some(Block::new(
        m.board,
        m.version,
        m.channel,
        m.commit,
        m.chip_id,
        m.flags,
        m.build_time,
    ))
}

/// `YYYYMMDD-HHMMSS` (UTC) of a Unix time: the build id of the status.
pub fn build_id(secs: u64) -> String {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    // civil date from days since 1970-01-01 (Howard Hinnant's algorithm)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rem / 3600,
        rem / 60 % 60,
        rem % 60
    )
}
