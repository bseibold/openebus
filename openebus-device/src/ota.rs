//! Firmware upload (`POST /update?size=<bytes>&crc=<zlib crc32>`).
//!
//! The response is streamed: `PROGRESS:<received>,<total>` lines, then a final
//! `DONE:` or `ERROR:` line.

use alloc::format;
use core::fmt::Debug;

use embedded_io_async::{Read, Write};

use crate::http::Request;

/// Head of the streamed (close-delimited) response.
pub const STREAM_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nConnection: close\r\n\r\n";

/// Size and CRC of the uploaded image, from the query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaParams {
    pub size: u32,
    pub crc: u32,
}

impl OtaParams {
    /// Valid only if the body length matches `size`.
    pub fn from_request(request: &Request<'_>) -> Option<Self> {
        let size: u32 = request.query_param("size")?.trim().parse().ok()?;
        let crc: u32 = request.query_param("crc")?.trim().parse().ok()?;
        (request.content_length? == size as usize).then_some(Self { size, crc })
    }
}

/// Where the image goes (the inactive app slot).
pub trait OtaSink {
    type Error: Debug;
    /// Writes the next chunk; `Ok(true)` once the image is complete and its
    /// CRC verified.
    fn write(&mut self, chunk: &[u8]) -> Result<bool, Self::Error>;
    /// Activates the written image for the next boot.
    fn finish(&mut self) -> Result<(), Self::Error>;
}

/// Result of [`receive`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaOutcome {
    /// The image is written, verified and activated: restart now.
    Done,
    Failed(&'static str),
}

/// Receives the body into `sink`, streaming progress to `socket`.
/// `initial` holds body bytes that arrived together with the request head.
pub async fn receive<S, K>(
    socket: &mut S,
    initial: &[u8],
    params: OtaParams,
    sink: &mut K,
    chunk: &mut [u8],
) -> OtaOutcome
where
    S: Read + Write,
    K: OtaSink,
{
    if socket.write_all(STREAM_HEAD).await.is_err() {
        return OtaOutcome::Failed("connection lost");
    }
    let total_len = params.size as usize;
    let mut initial = initial;
    let mut total = 0;

    let outcome = loop {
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
            break OtaOutcome::Failed("connection lost");
        }

        total += len;
        let _ = socket
            .write_all(format!("PROGRESS:{total},{total_len}\n").as_bytes())
            .await;

        match sink.write(&chunk[..len]) {
            Ok(true) => match sink.finish() {
                Ok(()) => break OtaOutcome::Done,
                Err(e) => {
                    log::warn!("OTA activation failed: {e:?}");
                    break OtaOutcome::Failed("activation failed");
                }
            },
            Ok(false) if total >= total_len => {
                break OtaOutcome::Failed("upload ended before image was complete");
            }
            Ok(false) => {}
            Err(e) => {
                log::warn!("OTA write failed: {e:?}");
                break OtaOutcome::Failed("write failed");
            }
        }
    };

    let line = match outcome {
        OtaOutcome::Done => "DONE:OTA Update Successful. Restarting...\n".into(),
        OtaOutcome::Failed(reason) => format!("ERROR:{reason}\n"),
    };
    let _ = socket.write_all(line.as_bytes()).await;
    let _ = socket.flush().await;
    outcome
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::collections::VecDeque;
    use std::string::String;
    use std::vec::Vec;

    use embassy_futures::block_on;
    use embedded_io_async::ErrorType;

    use super::*;
    use crate::http::parse;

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

    /// Accepts `expected`; complete when all of it arrived unchanged.
    struct MockSink {
        expected: Vec<u8>,
        written: Vec<u8>,
        finished: bool,
        fail_write: bool,
    }

    impl OtaSink for MockSink {
        type Error = &'static str;
        fn write(&mut self, chunk: &[u8]) -> Result<bool, Self::Error> {
            if self.fail_write {
                return Err("flash error");
            }
            self.written.extend_from_slice(chunk);
            Ok(self.written == self.expected)
        }
        fn finish(&mut self) -> Result<(), Self::Error> {
            self.finished = true;
            Ok(())
        }
    }

    fn image(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i * 7) as u8).collect()
    }

    fn run(
        image_len: usize,
        initial: &[u8],
        pieces: &[&[u8]],
        sink: &mut MockSink,
    ) -> (OtaOutcome, String) {
        let mut socket = MockSocket {
            input: pieces.iter().map(|p| p.to_vec()).collect(),
            output: Vec::new(),
        };
        let params = OtaParams {
            size: image_len as u32,
            crc: 0,
        };
        let mut chunk = [0u8; 16];
        let outcome = block_on(receive(&mut socket, initial, params, sink, &mut chunk));
        (outcome, String::from_utf8(socket.output).unwrap())
    }

    fn sink(expected: Vec<u8>) -> MockSink {
        MockSink {
            expected,
            written: Vec::new(),
            finished: false,
            fail_write: false,
        }
    }

    #[test]
    fn complete_upload_in_pieces() {
        let img = image(50);
        let mut sink = sink(img.clone());
        // initial body longer than one chunk, rest in odd-sized pieces
        let (outcome, output) = run(50, &img[..20], &[&img[20..23], &img[23..]], &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert!(sink.finished);
        assert_eq!(sink.written, img);
        assert!(output.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(output.contains("PROGRESS:16,50\n"));
        assert!(output.contains("PROGRESS:50,50\n"));
        assert!(output.ends_with("DONE:OTA Update Successful. Restarting...\n"));
    }

    #[test]
    fn extra_bytes_are_not_written() {
        let img = image(10);
        let mut with_garbage = img.clone();
        with_garbage.extend([0xee; 8]);
        let mut sink = sink(img.clone());
        let (outcome, _) = run(10, &with_garbage, &[], &mut sink);
        assert_eq!(outcome, OtaOutcome::Done);
        assert_eq!(sink.written, img);
    }

    #[test]
    fn connection_lost() {
        let img = image(40);
        let mut sink = sink(img.clone());
        let (outcome, output) = run(40, &[], &[&img[..25]], &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed("connection lost"));
        assert!(!sink.finished);
        assert!(output.ends_with("ERROR:connection lost\n"));
    }

    #[test]
    fn image_does_not_verify() {
        let img = image(20);
        let mut sink = sink(image(21)); // never complete
        let (outcome, _) = run(20, &img, &[], &mut sink);
        assert_eq!(
            outcome,
            OtaOutcome::Failed("upload ended before image was complete")
        );
        assert!(!sink.finished);
    }

    #[test]
    fn write_error() {
        let img = image(20);
        let mut sink = sink(img.clone());
        sink.fail_write = true;
        let (outcome, output) = run(20, &img, &[], &mut sink);
        assert_eq!(outcome, OtaOutcome::Failed("write failed"));
        assert!(output.ends_with("ERROR:write failed\n"));
    }

    #[test]
    fn params() {
        let req = |head: &'static [u8]| parse(head).unwrap();
        assert_eq!(
            OtaParams::from_request(&req(
                b"POST /update?size=12&crc=34 HTTP/1.1\r\nContent-Length: 12\r\n\r\n"
            )),
            Some(OtaParams { size: 12, crc: 34 })
        );
        // length mismatch, missing values
        for head in [
            &b"POST /update?size=12&crc=34 HTTP/1.1\r\nContent-Length: 13\r\n\r\n"[..],
            b"POST /update?size=12 HTTP/1.1\r\nContent-Length: 12\r\n\r\n",
            b"POST /update?size=12&crc=34 HTTP/1.1\r\n\r\n",
            b"POST /update?size=x&crc=34 HTTP/1.1\r\nContent-Length: 12\r\n\r\n",
        ] {
            assert_eq!(OtaParams::from_request(&req(head)), None);
        }
    }
}
