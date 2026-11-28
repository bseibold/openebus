//! Firmware upload (`POST /update?size=<bytes>&crc=<zlib crc32>`).
//!
//! The image must be signed by a key the running firmware trusts, see
//! `docs/firmware-signing.md`. An upload is rejected before anything is
//! written to flash if its header does not pass [`check_header`]; if it passes,
//! the response is streamed: `PROGRESS:<received>,<total>` lines, then a final
//! `DONE:` or `ERROR:` line. The signature sector is the last 4096 bytes of the
//! upload, so the signature can only be verified at the end; the slot is
//! activated only after that.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;
use core::fmt::Debug;

use embedded_io_async::{Read, Write};
use openebus_image::{Digest, HEADER_LEN, Metadata, Outcome, SECTOR_SIZE, verify_sector};

use crate::http::Request;
use crate::secureboot::SecureBootState;

/// Head of the streamed (close-delimited) response.
pub const STREAM_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n";

/// Whether the signature of an update must be valid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SignatureCheck {
    /// The image must be signed by a trusted key (the normal case; use this
    /// for everything the adapter fetches by itself).
    #[default]
    Required,
    /// Accept the image whatever its signature. Only for an upload where the
    /// user explicitly asked for it (`signature=skip`), never for an update
    /// downloaded from a server. The image must still parse and pass the
    /// update policy (board and chip).
    Skip,
}

/// Size, CRC and signature mode of the uploaded image, from the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaParams {
    pub size: u32,
    pub crc: u32,
    pub signature: SignatureCheck,
}

impl OtaParams {
    /// Valid only if the body length matches `size` and `signature` is
    /// absent or `skip`. This is the manual upload path (`POST /update`).
    pub fn from_request(request: &Request<'_>) -> Option<Self> {
        let size: u32 = request.query_param("size")?.trim().parse().ok()?;
        let crc: u32 = request.query_param("crc")?.trim().parse().ok()?;
        let signature = match request.query_param("signature") {
            None => SignatureCheck::Required,
            Some("skip") => SignatureCheck::Skip,
            Some(_) => return None,
        };
        (request.content_length? == size as usize).then_some(Self {
            size,
            crc,
            signature,
        })
    }
}

/// Why an update is refused by the update policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    /// The image is for another board.
    Board,
    /// The image is for another chip.
    Chip,
}

/// The update policy of this firmware version: may the running firmware be
/// replaced by `new`? Metadata only; trust is checked separately. First
/// version: same board and chip. Rules such as "no downgrade" or "stay on the
/// channel" belong here.
pub fn update_allowed(running: &Metadata<'_>, new: &Metadata<'_>) -> Result<(), PolicyError> {
    if running.board != new.board {
        return Err(PolicyError::Board);
    }
    if running.chip_id != new.chip_id {
        return Err(PolicyError::Chip);
    }
    Ok(())
}

/// The running firmware, against which an update is checked.
#[derive(Debug, Clone, Copy)]
pub struct Running<'a> {
    pub metadata: Metadata<'a>,
    /// Public keys (key ids) the firmware trusts.
    pub trusted_keys: &'a [[u8; 32]],
    /// The chip enforces Secure Boot (`Some` only if `SECURE_BOOT_EN` is
    /// set): an update must also be signed by a non-revoked key digest in
    /// the eFuses and must not have a lower `secure_version` than the
    /// eFuse counter, whatever the [`SignatureCheck`] mode, because the
    /// bootloader would refuse it otherwise.
    pub secure_boot: Option<&'a SecureBootState>,
    /// Size of the app slot the update goes into.
    pub slot_size: u32,
    /// Milliseconds since some start, to log how long the RSA verification
    /// took.
    pub now_ms: fn() -> u64,
}

/// Why an update is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaError {
    /// Not an openebus image (too short, magics, format, text fields).
    Layout(openebus_image::Error),
    /// The update policy refuses the image.
    Policy(PolicyError),
    /// The image is larger than the app slot.
    TooLarge,
    /// Unsigned image: the size is not a multiple of 4096 (header check) or
    /// the signature sector holds no signature block (end).
    Unsigned,
    /// Signature blocks present, none by a trusted key.
    UntrustedKey,
    /// A block by a trusted key does not verify (and no other does): the
    /// image was modified or damaged.
    BadSignature,
    /// The chip enforces Secure Boot and the image is not signed by one of
    /// its (non-revoked) eFuse keys, or is foreign or unsigned.
    SecureBoot,
    /// The image's `secure_version` is lower than the chip's eFuse counter.
    SecureVersion,
    /// The upload ended early or the connection was lost.
    ConnectionLost,
    /// The sink could not start (erase failed).
    Begin,
    /// The sink failed to write.
    Write,
    /// All bytes arrived, but the sink does not consider the image complete
    /// (CRC mismatch).
    Incomplete,
    /// Activating the verified image failed.
    Activation,
}

impl OtaError {
    /// Short text for the `ERROR:` line and HTTP responses.
    pub fn message(&self) -> &'static str {
        match self {
            OtaError::Layout(_) => "not an openebus firmware image",
            OtaError::Policy(PolicyError::Board) => "image is for another board",
            OtaError::Policy(PolicyError::Chip) => "image is for another chip",
            OtaError::TooLarge => "image does not fit the update slot",
            OtaError::Unsigned => "image is not signed",
            OtaError::UntrustedKey => "image is not signed by a trusted key",
            OtaError::BadSignature => "invalid signature, image modified or damaged",
            OtaError::SecureBoot => {
                "chip enforces Secure Boot: image is not signed by a key of the chip"
            }
            OtaError::SecureVersion => "secure version lower than the chip's",
            OtaError::ConnectionLost => "connection lost",
            OtaError::Begin => "ota begin failed",
            OtaError::Write => "write failed",
            OtaError::Incomplete => "upload ended before image was complete (crc mismatch)",
            OtaError::Activation => "activation failed",
        }
    }

    /// HTTP status line for an error that is reported before the streamed
    /// response started ([`OtaOutcome::Rejected`]).
    pub fn http_status(&self) -> &'static str {
        match self {
            OtaError::Layout(_)
            | OtaError::Policy(_)
            | OtaError::TooLarge
            | OtaError::SecureVersion => "400 Bad Request",
            OtaError::Unsigned
            | OtaError::UntrustedKey
            | OtaError::BadSignature
            | OtaError::SecureBoot => "403 Forbidden",
            _ => "500 Internal Server Error",
        }
    }
}

/// Early check of the first [`HEADER_LEN`] bytes of an upload of `size`
/// bytes. Only ever a rejection: acceptance here says nothing about the
/// signature. With [`SignatureCheck::Skip`], `header` may be shorter than
/// [`HEADER_LEN`] (a foreign image); if it holds a firmware block, the
/// update policy applies, otherwise the image must be an ESP app image for
/// the running chip and the metadata is `None` (no board check possible).
/// An image that exceeds the slot is [`OtaError::TooLarge`] in both modes.
pub fn check_header<'a>(
    header: &'a [u8],
    size: u32,
    running: &Running<'_>,
    signature: SignatureCheck,
) -> Result<Option<Metadata<'a>>, OtaError> {
    if size > running.slot_size {
        return Err(OtaError::TooLarge);
    }
    let secure_boot = running.secure_boot.filter(|sb| sb.enabled);
    if let Some(sb) = secure_boot {
        // The bootloader refuses anything that is not signed by a chip key,
        // so a skipped check cannot let a foreign or unsigned image in.
        let skip = signature == SignatureCheck::Skip;
        let meta = Metadata::parse(header).map_err(|e| {
            if skip {
                OtaError::SecureBoot
            } else {
                OtaError::Layout(e)
            }
        })?;
        update_allowed(&running.metadata, &meta).map_err(OtaError::Policy)?;
        if !is_signable_size(size as usize) {
            return Err(if skip {
                OtaError::SecureBoot
            } else {
                OtaError::Unsigned
            });
        }
        let version = openebus_image::secure_version(header).map_err(OtaError::Layout)?;
        if version < sb.secure_version {
            return Err(OtaError::SecureVersion);
        }
        return Ok(Some(meta));
    }
    if signature == SignatureCheck::Skip {
        // the signature is judged (and only logged) by `receive`
        return match Metadata::parse(header) {
            Ok(meta) => {
                update_allowed(&running.metadata, &meta).map_err(OtaError::Policy)?;
                Ok(Some(meta))
            }
            Err(_) => {
                // no openebus block: at least an ESP app image for this chip
                if header.len() < ESP_HEADER_LEN || header[0] != ESP_MAGIC {
                    return Err(OtaError::Layout(openebus_image::Error::TooShort));
                }
                let chip = u16::from_le_bytes([header[12], header[13]]);
                if chip != running.metadata.chip_id {
                    return Err(OtaError::Policy(PolicyError::Chip));
                }
                Ok(None)
            }
        };
    }
    let meta = Metadata::parse(header).map_err(OtaError::Layout)?;
    update_allowed(&running.metadata, &meta).map_err(OtaError::Policy)?;
    if !is_signable_size(size as usize) {
        return Err(OtaError::Unsigned);
    }
    Ok(Some(meta))
}

/// A signed image is the 4096-aligned ESP image plus the signature sector.
fn is_signable_size(size: usize) -> bool {
    size.is_multiple_of(SECTOR_SIZE) && size >= 2 * SECTOR_SIZE
}

/// Magic byte at offset 0 of an ESP app image.
const ESP_MAGIC: u8 = 0xe9;
/// Image header plus extended header; chip id is the u16 at offset 12.
const ESP_HEADER_LEN: usize = 24;

/// Where the image goes (the inactive app slot).
pub trait OtaSink {
    type Error: Debug;
    /// Prepares the slot (erase); called once, after the header check passed
    /// and before the first `write`.
    fn begin(&mut self, params: OtaParams) -> Result<(), Self::Error>;
    /// Writes the next chunk; `Ok(true)` once the image is complete and its
    /// CRC verified.
    fn write(&mut self, chunk: &[u8]) -> Result<bool, Self::Error>;
    /// Activates the written image for the next boot. Called only after the
    /// signature verified.
    fn finish(&mut self) -> Result<(), Self::Error>;
}

/// Result of [`receive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaOutcome {
    /// The image is written, verified and activated: restart now.
    Done,
    /// Rejected by the header check: nothing was written to the sink or sent
    /// to the socket. The caller answers with [`OtaError::http_status`].
    Rejected(OtaError),
    /// Failed after the response stream started; the `ERROR:` line was sent.
    Failed(OtaError),
}

/// The digest of everything before the last 4096 bytes, and those last 4096
/// bytes (the signature sector), collected while the image streams past.
struct Tracker {
    digest: Digest,
    /// Offset of the signature sector (upload size minus 4096).
    sector_at: usize,
    sector: Vec<u8>,
}

impl Tracker {
    fn new(size: usize) -> Self {
        Self {
            digest: Digest::new(),
            sector_at: size - SECTOR_SIZE,
            sector: Vec::with_capacity(SECTOR_SIZE),
        }
    }

    fn update(&mut self, chunk: &[u8]) {
        let pos = self.digest.position() + self.sector.len();
        let data = self.sector_at.saturating_sub(pos).min(chunk.len());
        self.digest.update(&chunk[..data]);
        self.sector.extend_from_slice(&chunk[data..]);
    }

    /// Image digest and signature sector, once all bytes arrived.
    fn into_parts(self) -> Option<([u8; 32], Box<[u8; SECTOR_SIZE]>)> {
        let sector: Box<[u8; SECTOR_SIZE]> = self.sector.into_boxed_slice().try_into().ok()?;
        Some((self.digest.finalize(), sector))
    }
}

/// Receives the body into `sink`, streaming progress to `socket`.
/// `initial` holds body bytes that arrived together with the request head.
pub async fn receive<S, K>(
    socket: &mut S,
    initial: &[u8],
    params: OtaParams,
    running: &Running<'_>,
    sink: &mut K,
    chunk: &mut [u8],
) -> OtaOutcome
where
    S: Read + Write,
    K: OtaSink,
{
    let total_len = params.size as usize;
    let mut initial = initial;
    let rejected = OtaOutcome::Rejected;

    // The header: the first network chunk may be smaller than HEADER_LEN.
    // A skipped check accepts foreign images, which may be shorter.
    let skip = params.signature == SignatureCheck::Skip;
    if params.size > running.slot_size {
        return rejected(OtaError::TooLarge);
    }
    let mut header = [0u8; HEADER_LEN];
    let need = if skip {
        if total_len < ESP_HEADER_LEN {
            return rejected(OtaError::Layout(openebus_image::Error::TooShort));
        }
        total_len.min(HEADER_LEN)
    } else {
        if total_len < HEADER_LEN {
            return rejected(OtaError::Layout(openebus_image::Error::TooShort));
        }
        HEADER_LEN
    };
    let mut len = 0;
    while len < need {
        if !initial.is_empty() {
            let n = initial.len().min(need - len);
            header[len..len + n].copy_from_slice(&initial[..n]);
            initial = &initial[n..];
            len += n;
            continue;
        }
        match socket.read(&mut header[len..need]).await {
            Ok(0) | Err(_) => return OtaOutcome::Failed(OtaError::ConnectionLost),
            Ok(n) => len += n,
        }
    }
    let meta = match check_header(&header[..need], params.size, running, params.signature) {
        Ok(meta) => meta,
        Err(e) => return rejected(e),
    };
    // digest and signature sector: always when signing is required (the
    // header check made sure the size fits); when skipping, if the size
    // allows a signature sector, only to log what it says
    let mut tracker = is_signable_size(total_len).then(|| Tracker::new(total_len));
    if skip {
        log::warn!("OTA: signature check skipped by request");
    }
    match &meta {
        Some(meta) => log::info!(
            "OTA image: board {} version {} channel {} commit {}",
            meta.board,
            meta.version,
            meta.channel,
            meta.commit
        ),
        None => log::warn!("OTA image has no openebus firmware block, board not checked"),
    }

    if socket.write_all(STREAM_HEAD).await.is_err() {
        return OtaOutcome::Failed(OtaError::ConnectionLost);
    }
    if let Err(e) = sink.begin(params) {
        log::warn!("OTA begin failed: {e:?}");
        return fail_streamed(socket, OtaError::Begin).await;
    }

    let mut total = 0;
    let mut complete;
    let mut next: &[u8] = &header[..need];
    let outcome = loop {
        if let Some(t) = tracker.as_mut() {
            t.update(next);
        }
        match sink.write(next) {
            Ok(done) => complete = done,
            Err(e) => {
                log::warn!("OTA write failed: {e:?}");
                break OtaOutcome::Failed(OtaError::Write);
            }
        }
        total += next.len();
        let _ = socket
            .write_all(format!("PROGRESS:{total},{total_len}\n").as_bytes())
            .await;
        if total >= total_len {
            break finish(sink, tracker, running, complete, skip, meta.is_none());
        }

        // fill one chunk (or up to the end of the body)
        let want = chunk.len().min(total_len - total);
        let mut len = 0;
        while len < want {
            if !initial.is_empty() {
                let n = initial.len().min(want - len);
                chunk[len..len + n].copy_from_slice(&initial[..n]);
                initial = &initial[n..];
                len += n;
                continue;
            }
            match socket.read(&mut chunk[len..want]).await {
                Ok(0) | Err(_) => break,
                Ok(n) => len += n,
            }
        }
        if len < want {
            break OtaOutcome::Failed(OtaError::ConnectionLost);
        }
        next = &chunk[..len];
    };

    let line = match outcome {
        OtaOutcome::Done => "DONE:OTA Update Successful. Restarting...\n".into(),
        OtaOutcome::Failed(e) | OtaOutcome::Rejected(e) => format!("ERROR:{}\n", e.message()),
    };
    let _ = socket.write_all(line.as_bytes()).await;
    let _ = socket.flush().await;
    outcome
}

/// Verifies the signature sector against the digest of the image; activates
/// only on success. With `skip` the signature is still evaluated and logged
/// (if there can be one), but never refuses the image.
fn finish<K: OtaSink>(
    sink: &mut K,
    tracker: Option<Tracker>,
    running: &Running<'_>,
    complete: bool,
    skip: bool,
    foreign: bool,
) -> OtaOutcome {
    if !complete {
        return OtaOutcome::Failed(OtaError::Incomplete);
    }
    let started = (running.now_ms)();
    let parts = tracker.and_then(Tracker::into_parts);
    let report = parts
        .as_ref()
        .map(|(digest, sector)| verify_sector(digest, sector, running.trusted_keys));
    let outcome = report.map(|r| r.outcome());
    // Secure Boot chip: the bootloader's own check, against the eFuse keys
    // that are not revoked.
    if let Some(sb) = running.secure_boot.filter(|sb| sb.enabled) {
        let chip = parts
            .as_ref()
            .map(|(digest, sector)| verify_sector(digest, sector, &sb.active_digests()).outcome());
        match chip {
            Some(Outcome::Signed) => {}
            Some(Outcome::Invalid) => return OtaOutcome::Failed(OtaError::BadSignature),
            _ => return OtaOutcome::Failed(OtaError::SecureBoot),
        }
    }
    if report.is_some_and(|r| {
        r.blocks
            .iter()
            .any(|b| !matches!(b, openebus_image::BlockStatus::Empty))
    }) {
        log::info!(
            "OTA: RSA signature verification took {} ms",
            (running.now_ms)().saturating_sub(started)
        );
    }
    if skip {
        let image = if foreign { "foreign image, " } else { "" };
        let what = match outcome {
            None => "no signature sector (size not a multiple of 4096)",
            Some(Outcome::Unsigned) => "image unsigned",
            Some(Outcome::Signed) => "image signed by a trusted key",
            Some(Outcome::Untrusted) => "image signed only by untrusted keys",
            Some(Outcome::Invalid) => "INVALID signature",
        };
        log::warn!("OTA: signature check skipped by request: {image}{what}");
    } else {
        match outcome {
            Some(Outcome::Signed) => {}
            Some(Outcome::Unsigned) | None => return OtaOutcome::Failed(OtaError::Unsigned),
            Some(Outcome::Untrusted) => return OtaOutcome::Failed(OtaError::UntrustedKey),
            Some(Outcome::Invalid) => return OtaOutcome::Failed(OtaError::BadSignature),
        }
    }
    match sink.finish() {
        Ok(()) => OtaOutcome::Done,
        Err(e) => {
            log::warn!("OTA activation failed: {e:?}");
            OtaOutcome::Failed(OtaError::Activation)
        }
    }
}

async fn fail_streamed<S: Write>(socket: &mut S, error: OtaError) -> OtaOutcome {
    let _ = socket
        .write_all(format!("ERROR:{}\n", error.message()).as_bytes())
        .await;
    let _ = socket.flush().await;
    OtaOutcome::Failed(error)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::collections::VecDeque;
    use std::string::String;
    use std::sync::OnceLock;
    use std::vec;
    use std::vec::Vec;

    use embassy_futures::block_on;
    use embedded_io_async::ErrorType;
    use openebus_image::{APP_DESC_MAGIC, BLOCK_OFFSET, Block, HEADER_LEN, esp, keys, sign};

    use super::*;
    use crate::http::parse;

    const SLOT: u32 = 0x1f0000;

    /// Socket delivering `input` in pieces, recording output.
    struct MockSocket {
        input: VecDeque<Vec<u8>>,
        output: Vec<u8>,
    }

    impl ErrorType for MockSocket {
        type Error = core::convert::Infallible;
    }

    impl Read for MockSocket {
        async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Self::Error> {
            let Some(mut piece) = self.input.pop_front() else {
                return Ok(0);
            };
            let n = piece.len().min(buf.len());
            buf[..n].copy_from_slice(&piece[..n]);
            if n < piece.len() {
                piece.drain(..n);
                self.input.push_front(piece);
            }
            Ok(n)
        }
    }

    impl Write for MockSocket {
        async fn write(&mut self, buf: &[u8]) -> Result<usize, Self::Error> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }

        async fn flush(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    /// Complete when `size` bytes arrived (the CRC is not modelled).
    #[derive(Default)]
    struct MockSink {
        size: usize,
        begun: bool,
        written: Vec<u8>,
        finished: bool,
        fail_write: bool,
    }

    impl OtaSink for MockSink {
        type Error = &'static str;
        fn begin(&mut self, params: OtaParams) -> Result<(), Self::Error> {
            self.begun = true;
            self.size = params.size as usize;
            Ok(())
        }
        fn write(&mut self, chunk: &[u8]) -> Result<bool, Self::Error> {
            assert!(self.begun, "write before begin");
            if self.fail_write {
                return Err("flash error");
            }
            self.written.extend_from_slice(chunk);
            Ok(self.written.len() == self.size)
        }
        fn finish(&mut self) -> Result<(), Self::Error> {
            self.finished = true;
            Ok(())
        }
    }

    // keys a..c of the image crate's fixtures (private PEMs; the public half is used for trust)
    const KEY_PEMS: [&str; 3] = [
        include_str!("../../openebus-image/tests/fixtures/keys/a.pem"),
        include_str!("../../openebus-image/tests/fixtures/keys/b.pem"),
        include_str!("../../openebus-image/tests/fixtures/keys/c.pem"),
    ];
    const A: usize = 0;
    const B: usize = 1;
    const C: usize = 2;

    fn key_id(k: usize) -> [u8; 32] {
        keys::key_id(&keys::parse_public_pem(KEY_PEMS[k]).unwrap()).unwrap()
    }

    fn sign_with(file: &[u8], ks: &[usize]) -> Vec<u8> {
        let mut v = file.to_vec();
        for &k in ks {
            v = sign::sign(&v, &keys::parse_private_pem(KEY_PEMS[k]).unwrap())
                .unwrap()
                .0;
        }
        v
    }

    fn put32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    /// Unsigned synthetic ESP image for `board`/`chip`, a few 4 KB sectors
    /// long, as `espflash save-image` writes it (not padded).
    fn image(board: &str, chip: u16) -> Vec<u8> {
        image_sv(board, chip, 0)
    }

    /// As [`image`], with this `secure_version` in the app descriptor.
    fn image_sv(board: &str, chip: u16, secure_version: u32) -> Vec<u8> {
        let mut v = vec![0xe9, 3, 2, 0x2f];
        put32(&mut v, 0x4200_0000);
        v.extend_from_slice(&[0; 8]);
        v[12..14].copy_from_slice(&5u16.to_le_bytes());
        v.resize(24, 0);
        v[23] = 1;
        let seg0 = HEADER_LEN - 0x20 + 6000;
        put32(&mut v, 0x3c00_0020);
        put32(&mut v, seg0 as u32);
        let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
        data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        data[4..8].copy_from_slice(&secure_version.to_le_bytes());
        let block = Block::new(board, "1.2.3", "dev", "5b6ef7f0", chip, 0, 1_700_000_000);
        data[BLOCK_OFFSET - 0x20..HEADER_LEN - 0x20].copy_from_slice(block.as_bytes());
        v.extend_from_slice(&data);
        for (addr, len) in [(0x3fc8_0000u32, 603usize), (0x4200_0020, 1001)] {
            put32(&mut v, addr);
            put32(&mut v, len as u32);
            v.extend((0..len).map(|i| (i * 13 + len) as u8));
        }
        let pos = v.len();
        v.resize((pos | 15) + 1 + 32, 0);
        esp::EspImage::parse(&v).unwrap().fix(&mut v);
        v
    }

    /// Unsigned image, padded to 4096, with an empty (0xFF) signature sector.
    fn aligned_empty_sector(board: &str, chip: u16) -> Vec<u8> {
        let mut v = image(board, chip);
        v.resize(v.len().next_multiple_of(4096) + 4096, 0xff);
        v
    }

    /// Signed images, made once (RSA is slow in debug builds).
    struct Fixtures {
        a: Vec<u8>,
        c: Vec<u8>,
        c_then_b: Vec<u8>,
    }

    fn fixtures() -> &'static Fixtures {
        static F: OnceLock<Fixtures> = OnceLock::new();
        F.get_or_init(|| {
            let img = image("ebus-v5", 5);
            Fixtures {
                a: sign_with(&img, &[A]),
                c: sign_with(&img, &[C]),
                c_then_b: sign_with(&img, &[C, B]),
            }
        })
    }

    fn clock() -> u64 {
        0
    }

    /// Runs `receive` with the running firmware "ebus-v5"/5 trusting `trusted`.
    /// The first `split` bytes come as `initial`, the rest in pieces of `piece`.
    fn run(
        img: &[u8],
        trusted: &[usize],
        split: usize,
        piece: usize,
        sink: &mut MockSink,
    ) -> (OtaOutcome, String) {
        run_with(img, trusted, split, piece, sink, SignatureCheck::Required)
    }

    fn run_slot(
        img: &[u8],
        trusted: &[usize],
        slot_size: u32,
        split: usize,
        piece: usize,
        sink: &mut MockSink,
        signature: SignatureCheck,
    ) -> (OtaOutcome, String) {
        run_full(img, trusted, None, slot_size, split, piece, sink, signature)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_full(
        img: &[u8],
        trusted: &[usize],
        secure_boot: Option<&SecureBootState>,
        slot_size: u32,
        split: usize,
        piece: usize,
        sink: &mut MockSink,
        signature: SignatureCheck,
    ) -> (OtaOutcome, String) {
        let run_img = image("ebus-v5", 5);
        let keys: Vec<[u8; 32]> = trusted.iter().map(|&k| key_id(k)).collect();
        let running = Running {
            metadata: Metadata::parse(&run_img).unwrap(),
            trusted_keys: &keys,
            secure_boot,
            slot_size,
            now_ms: clock,
        };
        let mut socket = MockSocket {
            input: img[split..].chunks(piece).map(|p| p.to_vec()).collect(),
            output: Vec::new(),
        };
        let params = OtaParams {
            size: img.len() as u32,
            crc: 0,
            signature,
        };
        let mut chunk = [0u8; 100];
        let outcome = block_on(receive(
            &mut socket,
            &img[..split],
            params,
            &running,
            sink,
            &mut chunk,
        ));
        (outcome, String::from_utf8(socket.output).unwrap())
    }

    fn run_with(
        img: &[u8],
        trusted: &[usize],
        split: usize,
        piece: usize,
        sink: &mut MockSink,
        signature: SignatureCheck,
    ) -> (OtaOutcome, String) {
        run_slot(img, trusted, SLOT, split, piece, sink, signature)
    }

    fn rejected_early(img: &[u8], trusted: &[usize], err: OtaError) {
        let mut sink = MockSink::default();
        let (outcome, output) = run(img, trusted, img.len(), 1000, &mut sink);
        assert_eq!(outcome, OtaOutcome::Rejected(err));
        assert!(!sink.begun && sink.written.is_empty() && !sink.finished);
        assert!(output.is_empty(), "nothing sent: {output:?}");
    }

    #[test]
    fn valid_signed_image() {
        let img = &fixtures().a;
        let mut sink = MockSink::default();
        let (outcome, output) = run(img, &[A], 20, 500, &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        assert_eq!(&sink.written, img);
        assert!(output.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(output.contains(&format!("PROGRESS:{0},{0}\n", img.len())));
        assert!(output.ends_with("DONE:OTA Update Successful. Restarting...\n"));
    }

    #[test]
    fn header_split_in_small_chunks() {
        let img = &fixtures().a;
        let mut sink = MockSink::default();
        let (outcome, _) = run(img, &[A], 3, 7, &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert_eq!(&sink.written, img);
        assert!(sink.finished);
    }

    #[test]
    fn chunk_sizes_around_the_sector_boundary() {
        let img = &fixtures().a;
        for piece in [1000, 4095, 4096, 4097, 5000] {
            let mut sink = MockSink::default();
            let (outcome, _) = run(img, &[A, B], 0, piece, &mut sink);
            assert_eq!(outcome, OtaOutcome::Done, "piece {piece}");
        }
    }

    #[test]
    fn extra_bytes_are_not_written() {
        let img = &fixtures().a;
        let mut with_garbage = img.clone();
        with_garbage.extend([0xee; 8]);
        let mut sink = MockSink::default();
        let run_img = image("ebus-v5", 5);
        let keys = [key_id(A)];
        let running = Running {
            metadata: Metadata::parse(&run_img).unwrap(),
            trusted_keys: &keys,
            secure_boot: None,
            slot_size: SLOT,
            now_ms: clock,
        };
        let mut socket = MockSocket {
            input: VecDeque::new(),
            output: Vec::new(),
        };
        let params = OtaParams {
            size: img.len() as u32,
            crc: 0,
            signature: SignatureCheck::Required,
        };
        let outcome = block_on(receive(
            &mut socket,
            &with_garbage,
            params,
            &running,
            &mut sink,
            &mut [0u8; 64],
        ));
        assert_eq!(outcome, OtaOutcome::Done);
        assert_eq!(&sink.written, img);
    }

    #[test]
    fn tampered_is_rejected_at_the_end() {
        let mut img = fixtures().a.clone();
        img[0x2c0 + 500] ^= 1;
        let mut sink = MockSink::default();
        let (outcome, output) = run(&img, &[A], 0, 333, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
        assert!(sink.begun);
        assert!(!sink.finished);
        assert!(output.ends_with("ERROR:invalid signature, image modified or damaged\n"));
        assert_eq!(OtaError::BadSignature.http_status(), "403 Forbidden");
    }

    #[test]
    fn tampered_padding_is_rejected_at_the_end() {
        // the 0xFF padding is covered by the digest as well
        let mut img = fixtures().a.clone();
        let sector = img.len() - 4096;
        img[sector - 1] = 0;
        let mut sink = MockSink::default();
        let (outcome, _) = run(&img, &[A], 0, 333, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
        assert!(!sink.finished);
    }

    #[test]
    fn damaged_signature_block_is_rejected_at_the_end() {
        // a block with a broken CRC is not present: unsigned
        let mut img = fixtures().a.clone();
        let sector = img.len() - 4096;
        img[sector + 20] ^= 1;
        let mut sink = MockSink::default();
        let (outcome, _) = run(&img, &[A], 0, 333, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::Unsigned));
        assert!(!sink.finished);
    }

    #[test]
    fn untrusted_key_rejected_at_the_end() {
        let img = &fixtures().c;
        let mut sink = MockSink::default();
        let (outcome, output) = run(img, &[A], 0, 700, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::UntrustedKey));
        assert!(sink.begun && !sink.finished);
        assert!(output.ends_with("ERROR:image is not signed by a trusted key\n"));
    }

    #[test]
    fn wrong_board_rejected_before_begin() {
        let img = aligned_empty_sector("other", 5);
        rejected_early(&img, &[A], OtaError::Policy(PolicyError::Board));
    }

    #[test]
    fn wrong_chip_rejected_before_begin() {
        let img = aligned_empty_sector("ebus-v5", 9);
        rejected_early(&img, &[A], OtaError::Policy(PolicyError::Chip));
    }

    #[test]
    fn too_large_rejected_before_begin() {
        let img = &fixtures().a;
        let mut sink = MockSink::default();
        let (outcome, output) = run_slot(
            img,
            &[A],
            img.len() as u32 - 1,
            img.len(),
            1000,
            &mut sink,
            SignatureCheck::Required,
        );
        assert_eq!(outcome, OtaOutcome::Rejected(OtaError::TooLarge));
        assert!(!sink.begun && output.is_empty());
        assert_eq!(OtaError::TooLarge.http_status(), "400 Bad Request");
        // exactly the slot size fits
        let mut sink = MockSink::default();
        let (outcome, _) = run_slot(
            img,
            &[A],
            img.len() as u32,
            0,
            1000,
            &mut sink,
            SignatureCheck::Required,
        );
        assert_eq!(outcome, OtaOutcome::Done);
    }

    #[test]
    fn unsigned_unaligned_rejected_before_begin() {
        let img = image("ebus-v5", 5);
        assert_ne!(img.len() % 4096, 0);
        rejected_early(&img, &[A], OtaError::Unsigned);
        assert_eq!(OtaError::Unsigned.http_status(), "403 Forbidden");
        // too short for a signature sector, though aligned
        let mut one = image("ebus-v5", 5);
        one.truncate(4096);
        rejected_early(&one, &[A], OtaError::Unsigned);
    }

    #[test]
    fn unsigned_aligned_rejected_at_the_end() {
        let img = aligned_empty_sector("ebus-v5", 5);
        let mut sink = MockSink::default();
        let (outcome, output) = run(&img, &[A], 0, 900, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::Unsigned));
        assert!(sink.begun && !sink.finished);
        assert!(output.ends_with("ERROR:image is not signed\n"));
    }

    #[test]
    fn not_an_image_rejected_before_begin() {
        let junk: Vec<u8> = (0..8192).map(|i| i as u8).collect();
        rejected_early(
            &junk,
            &[A],
            OtaError::Layout(openebus_image::Error::AppDescMagic),
        );
        let short = [0u8; 100];
        rejected_early(
            &short,
            &[A],
            OtaError::Layout(openebus_image::Error::TooShort),
        );
    }

    #[test]
    fn cosigned_image_with_only_second_key_trusted() {
        let img = &fixtures().c_then_b;
        let mut sink = MockSink::default();
        let (outcome, _) = run(img, &[A, B], 0, 250, &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        // a modified co-signed image fails as well
        let mut bad = img.clone();
        bad[0x2c0 + 10] ^= 0x40;
        let mut sink = MockSink::default();
        let (outcome, _) = run(&bad, &[B], 0, 250, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
        assert!(!sink.finished);
    }

    #[test]
    fn connection_lost() {
        let img = &fixtures().a;
        let mut sink = MockSink::default();
        let run_img = image("ebus-v5", 5);
        let keys = [key_id(A)];
        let running = Running {
            metadata: Metadata::parse(&run_img).unwrap(),
            trusted_keys: &keys,
            secure_boot: None,
            slot_size: SLOT,
            now_ms: clock,
        };
        let mut socket = MockSocket {
            input: VecDeque::from([img[..1500].to_vec()]),
            output: Vec::new(),
        };
        let params = OtaParams {
            size: img.len() as u32,
            crc: 0,
            signature: SignatureCheck::Required,
        };
        let o = block_on(receive(
            &mut socket,
            &[],
            params,
            &running,
            &mut sink,
            &mut [0u8; 100],
        ));
        assert_eq!(o, OtaOutcome::Failed(OtaError::ConnectionLost));
        assert!(!sink.finished);
        assert!(
            String::from_utf8(socket.output)
                .unwrap()
                .ends_with("ERROR:connection lost\n")
        );
    }

    #[test]
    fn write_error() {
        let img = &fixtures().a;
        let mut sink = MockSink {
            fail_write: true,
            ..Default::default()
        };
        let (outcome, output) = run(img, &[A], img.len(), 100, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::Write));
        assert!(!sink.finished);
        assert!(output.ends_with("ERROR:write failed\n"));
    }

    fn skipped(img: &[u8], trusted: &[usize]) -> (OtaOutcome, MockSink) {
        let mut sink = MockSink::default();
        let (outcome, _) = run_with(img, trusted, 20, 500, &mut sink, SignatureCheck::Skip);
        (outcome, sink)
    }

    #[test]
    fn skip_accepts_unsigned() {
        for img in [image("ebus-v5", 5), aligned_empty_sector("ebus-v5", 5)] {
            let (outcome, sink) = skipped(&img, &[A]);
            assert_eq!(outcome, OtaOutcome::Done);
            assert!(sink.finished);
            assert_eq!(sink.written, img);
        }
    }

    #[test]
    fn skip_accepts_untrusted_key() {
        let (outcome, sink) = skipped(&fixtures().c, &[A]);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
    }

    #[test]
    fn skip_accepts_tampered() {
        let mut img = fixtures().a.clone();
        img[0x2c0 + 500] ^= 1;
        let (outcome, sink) = skipped(&img, &[A]);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
    }

    #[test]
    fn skip_accepts_valid_and_odd_sizes() {
        assert_eq!(skipped(&fixtures().a, &[A]).0, OtaOutcome::Done);
        let mut longer = fixtures().a.clone();
        longer.extend([0; 16]);
        assert_eq!(skipped(&longer, &[A]).0, OtaOutcome::Done);
    }

    #[test]
    fn skip_still_applies_policy_layout_and_size() {
        for (img, err) in [
            (
                aligned_empty_sector("other", 5),
                OtaError::Policy(PolicyError::Board),
            ),
            (image("ebus-v5", 9), OtaError::Policy(PolicyError::Chip)),
        ] {
            let mut sink = MockSink::default();
            let (o, out) = run_with(&img, &[A], img.len(), 1000, &mut sink, SignatureCheck::Skip);
            assert_eq!(o, OtaOutcome::Rejected(err));
            assert!(!sink.begun && out.is_empty());
        }
        let img = image("ebus-v5", 5);
        let mut sink = MockSink::default();
        let (o, _) = run_slot(&img, &[A], 4096, 0, 1000, &mut sink, SignatureCheck::Skip);
        assert_eq!(o, OtaOutcome::Rejected(OtaError::TooLarge));
    }

    /// Image without the OEFW block (but a valid ESP header) of `len` bytes.
    fn foreign(chip: u16, len: usize) -> Vec<u8> {
        let mut v = vec![0x5a; len];
        v[0] = 0xe9;
        v[12..14].copy_from_slice(&chip.to_le_bytes());
        v
    }

    #[test]
    fn skip_accepts_image_without_block() {
        for len in [24, 100, HEADER_LEN - 1, HEADER_LEN, 5000, 8192] {
            let img = foreign(5, len);
            let mut sink = MockSink::default();
            let (o, _) = run_with(&img, &[], 10, 70, &mut sink, SignatureCheck::Skip);
            assert_eq!(o, OtaOutcome::Done, "len {len}");
            assert!(sink.finished);
            assert_eq!(sink.written, img);
        }
        // the whole image arrives with the request head
        let img = foreign(5, 50);
        let mut sink = MockSink::default();
        let (o, _) = run_with(&img, &[], 50, 70, &mut sink, SignatureCheck::Skip);
        assert_eq!(o, OtaOutcome::Done);
        assert_eq!(sink.written, img);
    }

    #[test]
    fn skip_rejects_bad_foreign_images() {
        let mut bad_magic = foreign(5, 3000);
        bad_magic[0] = 0;
        for (img, err) in [
            (foreign(9, 3000), OtaError::Policy(PolicyError::Chip)),
            (bad_magic, OtaError::Layout(openebus_image::Error::TooShort)),
            (
                foreign(5, 23),
                OtaError::Layout(openebus_image::Error::TooShort),
            ),
        ] {
            let mut sink = MockSink::default();
            let (o, out) = run_with(&img, &[], img.len(), 1000, &mut sink, SignatureCheck::Skip);
            assert_eq!(o, OtaOutcome::Rejected(err));
            assert!(!sink.begun && out.is_empty());
        }
    }

    #[test]
    fn required_rejects_image_without_block() {
        let img = foreign(5, 8192);
        let mut sink = MockSink::default();
        let (o, out) = run(&img, &[A], img.len(), 1000, &mut sink);
        assert!(
            matches!(o, OtaOutcome::Rejected(OtaError::Layout(_))),
            "{o:?}"
        );
        assert!(!sink.begun && out.is_empty());
    }

    #[test]
    fn policy() {
        let a = image("ebus-v5", 5);
        let b = image("ebus-v5", 5);
        let (a, b) = (Metadata::parse(&a).unwrap(), Metadata::parse(&b).unwrap());
        assert_eq!(update_allowed(&a, &b), Ok(()));
    }

    #[test]
    fn params() {
        let req = |head: &'static [u8]| parse(head).unwrap();
        assert_eq!(
            OtaParams::from_request(&req(
                b"POST /update?size=12&crc=34 HTTP/1.1\r\nContent-Length: 12\r\n\r\n"
            )),
            Some(OtaParams {
                size: 12,
                crc: 34,
                signature: SignatureCheck::Required
            })
        );
        assert_eq!(
            OtaParams::from_request(&req(
                b"POST /update?size=12&crc=34&signature=skip HTTP/1.1\r\nContent-Length: 12\r\n\r\n"
            ))
            .map(|p| p.signature),
            Some(SignatureCheck::Skip)
        );
        for head in [
            &b"POST /update?size=12&crc=34&signature=no HTTP/1.1\r\nContent-Length: 12\r\n\r\n"[..],
            b"POST /update?size=12&crc=34&signature= HTTP/1.1\r\nContent-Length: 12\r\n\r\n",
            b"POST /update?size=12&crc=34 HTTP/1.1\r\nContent-Length: 13\r\n\r\n",
            b"POST /update?size=12 HTTP/1.1\r\nContent-Length: 12\r\n\r\n",
            b"POST /update?size=12&crc=34 HTTP/1.1\r\n\r\n",
            b"POST /update?size=x&crc=34 HTTP/1.1\r\nContent-Length: 12\r\n\r\n",
        ] {
            assert_eq!(OtaParams::from_request(&req(head)), None);
        }
    }

    // --- chips that enforce Secure Boot ---

    use crate::secureboot::RawEfuse;

    /// Chip with Secure Boot on, the given key slots (key, revoked) and
    /// anti-rollback counter.
    fn chip(slots: &[(usize, bool)], version: u32) -> SecureBootState {
        let mut raw = RawEfuse::BLANK;
        raw.secure_boot_en = true;
        for (i, &(k, revoked)) in slots.iter().enumerate() {
            raw.key_purpose[i + 1] = 9 + i as u8;
            raw.key_blocks[i + 1] = key_id(k);
            raw.key_revoke[i] = revoked;
        }
        raw.secure_version_bits = (1u32 << version) - 1;
        SecureBootState::from_raw(&raw)
    }

    fn run_sb(
        img: &[u8],
        trusted: &[usize],
        sb: &SecureBootState,
        signature: SignatureCheck,
    ) -> (OtaOutcome, MockSink) {
        let mut sink = MockSink::default();
        let (outcome, _) = run_full(img, trusted, Some(sb), SLOT, 0, 1000, &mut sink, signature);
        (outcome, sink)
    }

    const REQ: SignatureCheck = SignatureCheck::Required;
    const SKIP: SignatureCheck = SignatureCheck::Skip;

    #[test]
    fn secure_boot_accepts_image_signed_by_chip_and_trusted_key() {
        let img = &fixtures().a;
        let (outcome, sink) = run_sb(img, &[A], &chip(&[(A, false)], 0), REQ);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        // any of several chip keys, co-signed image
        let (outcome, _) = run_sb(
            &fixtures().c_then_b,
            &[B],
            &chip(&[(A, false), (B, false)], 0),
            REQ,
        );
        assert_eq!(outcome, OtaOutcome::Done);
    }

    #[test]
    fn secure_boot_off_changes_nothing() {
        let img = &fixtures().a;
        // chip keys do not matter without Secure Boot, even if burned
        let mut off = chip(&[(B, false)], 5);
        off.enabled = false;
        let (outcome, _) = run_sb(img, &[A], &off, REQ);
        assert_eq!(outcome, OtaOutcome::Done);
        let (outcome, _) = run_sb(&aligned_empty_sector("ebus-v5", 5), &[A], &off, SKIP);
        assert_eq!(outcome, OtaOutcome::Done);
    }

    #[test]
    fn secure_boot_requires_a_chip_key_even_if_firmware_trusts_the_signer() {
        let img = &fixtures().a;
        let (outcome, sink) = run_sb(img, &[A], &chip(&[(B, false)], 0), REQ);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
        assert!(!sink.finished);
        assert!(OtaError::SecureBoot.message().contains("Secure Boot"));
        // no keys readable at all
        let (outcome, _) = run_sb(img, &[A], &chip(&[], 0), REQ);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
    }

    #[test]
    fn secure_boot_ignores_revoked_chip_keys() {
        let img = &fixtures().a;
        let (outcome, sink) = run_sb(img, &[A], &chip(&[(A, true), (B, false)], 0), REQ);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
        assert!(!sink.finished);
        let (outcome, _) = run_sb(img, &[A], &chip(&[(A, true)], 0), SKIP);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
        // a non-revoked co-signature saves it
        let (outcome, _) = run_sb(
            &fixtures().c_then_b,
            &[B],
            &chip(&[(C, true), (B, false)], 0),
            REQ,
        );
        assert_eq!(outcome, OtaOutcome::Done);
    }

    #[test]
    fn secure_boot_required_mode_also_needs_firmware_trust() {
        let img = &fixtures().a;
        let (outcome, sink) = run_sb(img, &[B], &chip(&[(A, false)], 0), REQ);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::UntrustedKey));
        assert!(!sink.finished);
    }

    #[test]
    fn secure_boot_skip_needs_only_a_chip_key() {
        let img = &fixtures().a;
        // the firmware trusts nothing that signed it
        let (outcome, sink) = run_sb(img, &[B], &chip(&[(A, false)], 0), SKIP);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        // signed by a key that is not a chip key
        let (outcome, sink) = run_sb(&fixtures().c, &[C], &chip(&[(A, false)], 0), SKIP);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
        assert!(!sink.finished);
    }

    #[test]
    fn secure_boot_skip_refuses_unsigned_and_foreign_images() {
        let sb = chip(&[(A, false)], 0);
        // unsigned, but with a (empty) signature sector
        let (outcome, sink) = run_sb(&aligned_empty_sector("ebus-v5", 5), &[A], &sb, SKIP);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
        assert!(!sink.finished);
        // not 4096-aligned: rejected before anything is written
        let unaligned = image("ebus-v5", 5);
        let (outcome, sink) = run_sb(&unaligned, &[A], &sb, SKIP);
        assert_eq!(outcome, OtaOutcome::Rejected(OtaError::SecureBoot));
        assert!(!sink.begun);
        // foreign image: an ESP image without the openebus block
        let mut foreign = aligned_empty_sector("ebus-v5", 5);
        foreign[BLOCK_OFFSET..BLOCK_OFFSET + 4].copy_from_slice(b"XXXX");
        let (outcome, sink) = run_sb(&foreign, &[A], &sb, SKIP);
        assert_eq!(outcome, OtaOutcome::Rejected(OtaError::SecureBoot));
        assert!(!sink.begun);
        // another board is still refused by the policy
        let (outcome, _) = run_sb(&aligned_empty_sector("other", 5), &[A], &sb, SKIP);
        assert_eq!(
            outcome,
            OtaOutcome::Rejected(OtaError::Policy(PolicyError::Board))
        );
    }

    #[test]
    fn secure_boot_required_keeps_its_early_errors() {
        let sb = chip(&[(A, false)], 0);
        let (outcome, _) = run_sb(&image("ebus-v5", 5), &[A], &sb, REQ);
        assert_eq!(outcome, OtaOutcome::Rejected(OtaError::Unsigned));
        let (outcome, _) = run_sb(&aligned_empty_sector("ebus-v5", 5), &[A], &sb, REQ);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::SecureBoot));
    }

    #[test]
    fn secure_boot_modified_image_is_invalid() {
        let mut bad = fixtures().a.clone();
        bad[0x2c0 + 10] ^= 0x40;
        for mode in [REQ, SKIP] {
            let (outcome, sink) = run_sb(&bad, &[A], &chip(&[(A, false)], 0), mode);
            assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
            assert!(!sink.finished);
        }
    }

    #[test]
    fn secure_boot_anti_rollback() {
        let img = sign_with(&image_sv("ebus-v5", 5, 2), &[A]);
        for mode in [REQ, SKIP] {
            // lower than the counter: rejected on the header
            let (outcome, sink) = run_sb(&img, &[A], &chip(&[(A, false)], 3), mode);
            assert_eq!(outcome, OtaOutcome::Rejected(OtaError::SecureVersion));
            assert!(!sink.begun);
            // equal or higher: accepted
            for counter in [0, 2] {
                let (outcome, _) = run_sb(&img, &[A], &chip(&[(A, false)], counter), mode);
                assert_eq!(outcome, OtaOutcome::Done, "counter {counter}");
            }
        }
        assert_eq!(
            OtaError::SecureVersion.message(),
            "secure version lower than the chip's"
        );
        // without Secure Boot the counter is not our business
        let mut off = chip(&[(A, false)], 3);
        off.enabled = false;
        let (outcome, _) = run_sb(&img, &[A], &off, REQ);
        assert_eq!(outcome, OtaOutcome::Done);
    }
}
