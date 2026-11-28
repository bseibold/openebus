//! Firmware upload (`POST /update?size=<bytes>&crc=<zlib crc32>`).
//!
//! The image must be signed by a key the running firmware trusts, see
//! `docs/firmware-signing.md`. An upload is rejected before anything is
//! written to flash if its header does not pass [`check_header`]; if it passes,
//! the response is streamed: `PROGRESS:<received>,<total>` lines, then a final
//! `DONE:` or `ERROR:` line. The slot is activated only after the signature
//! over the whole image verified.

use alloc::format;
use core::fmt::Debug;

use embedded_io_async::{Read, Write};
use openebus_image::{
    Digest, HEADER_LEN, Metadata, SLOT_COUNT, Slot, TRAILER_LEN, key_id, slots, verify,
};

use crate::http::Request;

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
    /// Public keys the firmware trusts.
    pub trusted_keys: &'a [[u8; 32]],
}

/// Why an update is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaError {
    /// Not an openebus image (too short, magics, format, text fields).
    Layout(openebus_image::Error),
    /// The update policy refuses the image.
    Policy(PolicyError),
    /// Unsigned image (`signed_len` 0 or all slots empty).
    Unsigned,
    /// `signed_len` is not the upload size minus the 33 trailer bytes.
    SignedLen,
    /// No slot holds a key id the firmware trusts.
    UntrustedKey,
    /// A trusted key's slot (or all) holds an invalid signature: the image
    /// was modified or damaged.
    BadSignature,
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
            OtaError::Unsigned => "image is not signed",
            OtaError::SignedLen => "signed length does not match the image size",
            OtaError::UntrustedKey => "image is not signed by a trusted key",
            OtaError::BadSignature => "invalid signature, image modified or damaged",
            OtaError::ConnectionLost => "connection lost",
            OtaError::Begin => "ota begin failed",
            OtaError::Write => "write failed",
            OtaError::Incomplete => "upload ended before image was complete (crc mismatch)",
            OtaError::Activation => "activation failed",
        }
    }

    /// HTTP status line for an error that is reported before the streamed
    /// response started ([`OtaError::is_early`]).
    pub fn http_status(&self) -> &'static str {
        match self {
            OtaError::Layout(_) | OtaError::SignedLen | OtaError::Policy(_) => "400 Bad Request",
            OtaError::Unsigned | OtaError::UntrustedKey | OtaError::BadSignature => "403 Forbidden",
            _ => "500 Internal Server Error",
        }
    }

    /// Rejected by the header check, before the response stream started and
    /// before anything was written to the sink. The caller answers with
    /// [`OtaError::http_status`].
    pub fn is_early(&self) -> bool {
        matches!(
            self,
            OtaError::Layout(_)
                | OtaError::Policy(_)
                | OtaError::Unsigned
                | OtaError::SignedLen
                | OtaError::UntrustedKey
        )
    }
}

/// Early check of the first [`HEADER_LEN`] bytes of an upload of `size`
/// bytes. Only ever a rejection: acceptance here says nothing about the
/// signature. With [`SignatureCheck::Skip`], `header` may be shorter than
/// [`HEADER_LEN`] (a foreign image); if it holds a firmware block, the
/// update policy applies, otherwise the image must be an ESP app image for
/// the running chip and the metadata is `None` (no board check possible).
/// Returns the metadata and the slots.
pub fn check_header<'a>(
    header: &'a [u8],
    size: u32,
    running: &Running<'_>,
    signature: SignatureCheck,
) -> Result<(Option<Metadata<'a>>, [Slot; SLOT_COUNT]), OtaError> {
    if signature == SignatureCheck::Skip {
        // the signature is judged (and only logged) by `receive`
        return match Metadata::parse(header) {
            Ok(meta) => {
                update_allowed(&running.metadata, &meta).map_err(OtaError::Policy)?;
                let slots = slots(header).map_err(OtaError::Layout)?;
                Ok((Some(meta), slots))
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
                let empty = Slot {
                    key_id: [0; 8],
                    signature: [0; 64],
                };
                Ok((None, [empty; SLOT_COUNT]))
            }
        };
    }
    let meta = Metadata::parse(header).map_err(OtaError::Layout)?;
    update_allowed(&running.metadata, &meta).map_err(OtaError::Policy)?;
    if meta.signed_len == 0 {
        return Err(OtaError::Unsigned);
    }
    if meta.signed_len as usize + TRAILER_LEN != size as usize {
        return Err(OtaError::SignedLen);
    }
    let slots = slots(header).map_err(OtaError::Layout)?;
    if slots.iter().all(Slot::is_empty) {
        return Err(OtaError::Unsigned);
    }
    let trusted =
        |s: &Slot| !s.is_empty() && running.trusted_keys.iter().any(|k| key_id(k) == s.key_id);
    if !slots.iter().any(trusted) {
        return Err(OtaError::UntrustedKey);
    }
    Ok((Some(meta), slots))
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
    /// Rejected or failed. For [`OtaError::is_early`] nothing was sent to the
    /// socket yet.
    Failed(OtaError),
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

    // The header: the first network chunk may be smaller than HEADER_LEN.
    // A skipped check accepts foreign images, which may be shorter.
    let skip = params.signature == SignatureCheck::Skip;
    let mut header = [0u8; HEADER_LEN];
    let need = if skip {
        if total_len < ESP_HEADER_LEN {
            return OtaOutcome::Failed(OtaError::Layout(openebus_image::Error::TooShort));
        }
        total_len.min(HEADER_LEN)
    } else {
        if total_len < HEADER_LEN + TRAILER_LEN {
            return OtaOutcome::Failed(OtaError::Layout(openebus_image::Error::TooShort));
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
    let (meta, slots) = match check_header(&header[..need], params.size, running, params.signature)
    {
        Ok(ok) => ok,
        Err(e) => return OtaOutcome::Failed(e),
    };
    let mut digest = match meta
        .as_ref()
        .map(|m| (Digest::new(m.signed_len), m.signed_len))
    {
        Some((Ok(d), signed_len)) if signed_len as usize + TRAILER_LEN == total_len => Some(d),
        // unsigned, inconsistent or foreign: only acceptable when skipping
        _ if skip => None,
        _ => return OtaOutcome::Failed(OtaError::SignedLen),
    };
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
        if let Some(d) = digest.as_mut() {
            d.update(next);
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
            break finish(
                sink,
                digest,
                &slots,
                running,
                complete,
                skip,
                meta.is_none(),
            );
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
        OtaOutcome::Failed(e) => format!("ERROR:{}\n", e.message()),
    };
    let _ = socket.write_all(line.as_bytes()).await;
    let _ = socket.flush().await;
    outcome
}

/// Verifies the signature over the whole image; activates only on success.
/// With `skip` the signature is still evaluated and logged, but never
/// refuses the image.
fn finish<K: OtaSink>(
    sink: &mut K,
    digest: Option<Digest>,
    slots: &[Slot; SLOT_COUNT],
    running: &Running<'_>,
    complete: bool,
    skip: bool,
    foreign: bool,
) -> OtaOutcome {
    if !complete {
        return OtaOutcome::Failed(OtaError::Incomplete);
    }
    let result = digest.map(|d| verify(&d.finalize(), slots, running.trusted_keys));
    if skip {
        match result {
            None if foreign => {
                log::warn!("OTA: signature check skipped by request: foreign image, no signature")
            }
            None => log::warn!("OTA: signature check skipped by request: image unsigned"),
            Some(Ok(by)) => log::warn!(
                "OTA: signature check skipped by request: image signed by a trusted key ({by:?})"
            ),
            Some(Err(_)) => {
                log::warn!("OTA: signature check skipped by request: INVALID signature")
            }
        }
    } else if !matches!(result, Some(Ok(_))) {
        return OtaOutcome::Failed(OtaError::BadSignature);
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
    use std::vec;
    use std::vec::Vec;

    use embassy_futures::block_on;
    use embedded_io_async::ErrorType;
    use openebus_image::{APP_DESC_MAGIC, BLOCK_OFFSET, Block, SLOTS_END, esp, keys, sign};

    use super::*;
    use crate::http::parse;

    const SEED_A: [u8; 32] = [1; 32];
    const SEED_B: [u8; 32] = [2; 32];
    const SEED_C: [u8; 32] = [3; 32];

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

    fn pubkey(seed: &[u8; 32]) -> [u8; 32] {
        keys::public_key(seed)
    }

    fn put32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_le_bytes());
    }

    /// Unsigned synthetic ESP image for `board`/`chip`, a few KB long.
    fn image(board: &str, chip: u16) -> Vec<u8> {
        let mut v = vec![0xe9, 3, 2, 0x2f];
        put32(&mut v, 0x4200_0000);
        v.extend_from_slice(&[0; 8]);
        v[12..14].copy_from_slice(&5u16.to_le_bytes());
        v.resize(24, 0);
        v[23] = 1;
        let seg0 = 0x2c0 - 0x20 + 1000;
        put32(&mut v, 0x3c00_0020);
        put32(&mut v, seg0 as u32);
        let mut data: Vec<u8> = (0..seg0).map(|i| (i * 7 + 3) as u8).collect();
        data[..4].copy_from_slice(&APP_DESC_MAGIC.to_le_bytes());
        let block = Block::new(board, "1.2.3", "dev", "5b6ef7f0", chip, 0, 1_700_000_000);
        data[BLOCK_OFFSET - 0x20..SLOTS_END - 0x20].copy_from_slice(block.as_bytes());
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

    fn signed(board: &str, chip: u16, seeds: &[&[u8; 32]]) -> Vec<u8> {
        let mut v = image(board, chip);
        for seed in seeds {
            sign::sign_image(&mut v, seed).unwrap();
        }
        v
    }

    fn running(trusted: &[[u8; 32]]) -> (Vec<u8>, Vec<[u8; 32]>) {
        (image("ebus-v5", 5), trusted.to_vec())
    }

    /// Runs `receive` with the running firmware "ebus-v5"/5 trusting `trusted`.
    /// The first `split` bytes come as `initial`, the rest in pieces of `piece`.
    fn run(
        img: &[u8],
        trusted: &[[u8; 32]],
        split: usize,
        piece: usize,
        sink: &mut MockSink,
    ) -> (OtaOutcome, String) {
        run_with(img, trusted, split, piece, sink, SignatureCheck::Required)
    }

    fn run_with(
        img: &[u8],
        trusted: &[[u8; 32]],
        split: usize,
        piece: usize,
        sink: &mut MockSink,
        signature: SignatureCheck,
    ) -> (OtaOutcome, String) {
        let (run_img, keys) = running(trusted);
        let running = Running {
            metadata: Metadata::parse(&run_img).unwrap(),
            trusted_keys: &keys,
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

    fn rejected_early(img: &[u8], trusted: &[[u8; 32]], err: OtaError) {
        let mut sink = MockSink::default();
        let (outcome, output) = run(img, trusted, img.len(), 1000, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(err));
        assert!(err.is_early());
        assert!(!sink.begun && sink.written.is_empty() && !sink.finished);
        assert!(output.is_empty(), "nothing sent: {output:?}");
    }

    #[test]
    fn valid_signed_image() {
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        let mut sink = MockSink::default();
        let (outcome, output) = run(&img, &[pubkey(&SEED_A)], 20, 500, &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        assert_eq!(sink.written, img);
        assert!(output.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(output.contains(&format!("PROGRESS:{0},{0}\n", img.len())));
        assert!(output.ends_with("DONE:OTA Update Successful. Restarting...\n"));
    }

    #[test]
    fn header_split_in_small_chunks() {
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        let mut sink = MockSink::default();
        let (outcome, _) = run(&img, &[pubkey(&SEED_A)], 3, 7, &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert_eq!(sink.written, img);
        assert!(sink.finished);
    }

    #[test]
    fn extra_bytes_are_not_written() {
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        let mut with_garbage = img.clone();
        with_garbage.extend([0xee; 8]);
        let mut sink = MockSink::default();
        let (run_img, keys) = running(&[pubkey(&SEED_A)]);
        let running = Running {
            metadata: Metadata::parse(&run_img).unwrap(),
            trusted_keys: &keys,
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
        assert_eq!(sink.written, img);
    }

    #[test]
    fn tampered_after_header_is_rejected_at_the_end() {
        let mut img = signed("ebus-v5", 5, &[&SEED_A]);
        img[0x2c0 + 500] ^= 1;
        let mut sink = MockSink::default();
        let (outcome, output) = run(&img, &[pubkey(&SEED_A)], 0, 333, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
        assert!(sink.begun);
        assert!(!sink.finished);
        assert!(output.ends_with("ERROR:invalid signature, image modified or damaged\n"));
        assert_eq!(OtaError::BadSignature.http_status(), "403 Forbidden");
    }

    #[test]
    fn tampered_signature_is_rejected_at_the_end() {
        let mut img = signed("ebus-v5", 5, &[&SEED_A]);
        img[SLOTS_START_FOR_TEST + 20] ^= 1;
        let mut sink = MockSink::default();
        let (outcome, _) = run(&img, &[pubkey(&SEED_A)], 0, 333, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
        assert!(!sink.finished);
    }
    const SLOTS_START_FOR_TEST: usize = openebus_image::SLOTS_START;

    #[test]
    fn untrusted_key_rejected_before_begin() {
        let img = signed("ebus-v5", 5, &[&SEED_C]);
        rejected_early(&img, &[pubkey(&SEED_A)], OtaError::UntrustedKey);
    }

    #[test]
    fn wrong_board_rejected_before_begin() {
        let img = signed("other", 5, &[&SEED_A]);
        rejected_early(
            &img,
            &[pubkey(&SEED_A)],
            OtaError::Policy(PolicyError::Board),
        );
    }

    #[test]
    fn wrong_chip_rejected_before_begin() {
        let img = signed("ebus-v5", 9, &[&SEED_A]);
        rejected_early(
            &img,
            &[pubkey(&SEED_A)],
            OtaError::Policy(PolicyError::Chip),
        );
    }

    #[test]
    fn unsigned_rejected_before_begin() {
        let img = image("ebus-v5", 5);
        rejected_early(&img, &[pubkey(&SEED_A)], OtaError::Unsigned);
    }

    #[test]
    fn signed_len_mismatch_rejected_before_begin() {
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        let mut longer = img.clone();
        longer.extend([0; 16]);
        rejected_early(&longer, &[pubkey(&SEED_A)], OtaError::SignedLen);
    }

    #[test]
    fn not_an_image_rejected_before_begin() {
        let junk: Vec<u8> = (0..2000).map(|i| i as u8).collect();
        rejected_early(
            &junk,
            &[pubkey(&SEED_A)],
            OtaError::Layout(openebus_image::Error::AppDescMagic),
        );
        let short = [0u8; 100];
        rejected_early(
            &short,
            &[pubkey(&SEED_A)],
            OtaError::Layout(openebus_image::Error::TooShort),
        );
    }

    #[test]
    fn cosigned_image_with_only_second_key_trusted() {
        let img = signed("ebus-v5", 5, &[&SEED_C, &SEED_B]);
        let mut sink = MockSink::default();
        let (outcome, _) = run(&img, &[pubkey(&SEED_A), pubkey(&SEED_B)], 0, 250, &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        // a modified co-signed image fails as well
        let mut bad = img.clone();
        bad[0x2c0 + 10] ^= 0x40;
        let mut sink = MockSink::default();
        let (outcome, _) = run(&bad, &[pubkey(&SEED_B)], 0, 250, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::BadSignature));
        assert!(!sink.finished);
    }

    #[test]
    fn connection_lost() {
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        let mut sink = MockSink::default();
        let (run_img, keys) = running(&[pubkey(&SEED_A)]);
        let running = Running {
            metadata: Metadata::parse(&run_img).unwrap(),
            trusted_keys: &keys,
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
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        let mut sink = MockSink {
            fail_write: true,
            ..Default::default()
        };
        let (outcome, output) = run(&img, &[pubkey(&SEED_A)], img.len(), 100, &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed(OtaError::Write));
        assert!(!sink.finished);
        assert!(output.ends_with("ERROR:write failed\n"));
    }

    fn skipped(img: &[u8], trusted: &[[u8; 32]]) -> (OtaOutcome, MockSink) {
        let mut sink = MockSink::default();
        let (outcome, _) = run_with(img, trusted, 20, 500, &mut sink, SignatureCheck::Skip);
        (outcome, sink)
    }

    #[test]
    fn skip_accepts_unsigned() {
        let img = image("ebus-v5", 5);
        let (outcome, sink) = skipped(&img, &[pubkey(&SEED_A)]);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        assert_eq!(sink.written, img);
    }

    #[test]
    fn skip_accepts_untrusted_key() {
        let img = signed("ebus-v5", 5, &[&SEED_C]);
        let (outcome, sink) = skipped(&img, &[pubkey(&SEED_A)]);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
    }

    #[test]
    fn skip_accepts_tampered() {
        let mut img = signed("ebus-v5", 5, &[&SEED_A]);
        img[0x2c0 + 500] ^= 1;
        let (outcome, sink) = skipped(&img, &[pubkey(&SEED_A)]);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
    }

    #[test]
    fn skip_accepts_valid_and_wrong_size_signed_len() {
        let img = signed("ebus-v5", 5, &[&SEED_A]);
        assert_eq!(skipped(&img, &[pubkey(&SEED_A)]).0, OtaOutcome::Done);
        let mut longer = img.clone();
        longer.extend([0; 16]);
        assert_eq!(skipped(&longer, &[pubkey(&SEED_A)]).0, OtaOutcome::Done);
    }

    #[test]
    fn skip_still_applies_policy_and_layout() {
        for (img, err) in [
            (
                signed("other", 5, &[&SEED_A]),
                OtaError::Policy(PolicyError::Board),
            ),
            (image("ebus-v5", 9), OtaError::Policy(PolicyError::Chip)),
        ] {
            let mut sink = MockSink::default();
            let (o, out) = run_with(
                &img,
                &[pubkey(&SEED_A)],
                img.len(),
                1000,
                &mut sink,
                SignatureCheck::Skip,
            );
            assert_eq!(o, OtaOutcome::Failed(err));
            assert!(!sink.begun && out.is_empty());
        }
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
        for len in [24, 100, 0x2c0 - 1, 0x2c0, 5000] {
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
            assert_eq!(o, OtaOutcome::Failed(err));
            assert!(!sink.begun && out.is_empty());
        }
    }

    #[test]
    fn required_rejects_image_without_block() {
        let img = foreign(5, 3000);
        let mut sink = MockSink::default();
        let (o, out) = run(&img, &[pubkey(&SEED_A)], img.len(), 1000, &mut sink);
        assert!(
            matches!(o, OtaOutcome::Failed(OtaError::Layout(_))),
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
}
