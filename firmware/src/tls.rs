//! TLS 1.3 client sessions (embedded-tls), shared by the update client and
//! MQTT: the hardware RNG, the record buffer sizes, and a crypto provider
//! that checks the server certificate against a CA certificate if one is
//! given.
//!
//! The check (embedded-tls `CertVerifier`): the chain the server sends must
//! lead up to the CA (the CA signed the topmost certificate sent, or is it),
//! each certificate signed by the next one up (ECDSA P-256/P-384 or RSA), the
//! server's handshake signed with the key of its certificate, and the host
//! name in the certificate (CN or SAN) when connecting by name. There is no
//! clock, so validity dates are not checked.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::RefCell;

use embedded_io_async::{Error as _, ErrorKind, ErrorType, Read, Write};
use embedded_tls::pki::CertVerifier;
use embedded_tls::{
    Aes128GcmSha256, CertificateRef, CertificateVerifyRef, CryptoProvider, NoClock, TlsCipherSuite,
    TlsError, TlsVerifier,
};

/// The one cipher suite offered (every TLS 1.3 server has it).
pub type Suite = Aes128GcmSha256;

/// TLS record buffers: a record is up to 16 KB, so the read buffer must
/// hold one (plus the record header and the AEAD tag); the write buffer only
/// has to hold what we send at once (records are cut to its size).
pub const READ_BUF: usize = 16 * 1024 + 256;
pub const WRITE_BUF: usize = 2048;

/// Room for the copy of the server's certificate chain kept between the
/// certificate and the signature check.
const CHAIN_SIZE: usize = 8192;

/// The hardware RNG as `rand_core` RNG for TLS (the key exchange and the
/// client random). With WiFi running it is a true random number generator.
pub struct HwRng(pub esp_hal::rng::Rng);

impl HwRng {
    pub fn new() -> Self {
        Self(esp_hal::rng::Rng::new())
    }
}

impl Default for HwRng {
    fn default() -> Self {
        Self::new()
    }
}

impl rand_core::RngCore for HwRng {
    fn next_u32(&mut self) -> u32 {
        self.0.random()
    }

    fn next_u64(&mut self) -> u64 {
        (u64::from(self.0.random()) << 32) | u64::from(self.0.random())
    }

    fn fill_bytes(&mut self, dest: &mut [u8]) {
        for chunk in dest.chunks_mut(4) {
            chunk.copy_from_slice(&self.0.random().to_le_bytes()[..chunk.len()]);
        }
    }

    fn try_fill_bytes(&mut self, dest: &mut [u8]) -> Result<(), rand_core::Error> {
        self.fill_bytes(dest);
        Ok(())
    }
}

impl rand_core::CryptoRng for HwRng {}

/// The certificate check, remembering whether it refused the server: its
/// errors are not distinct from other handshake errors (a CA key of another
/// type than the signature, for one, is a `DecodeError`).
pub struct Verifier<'a> {
    inner: CertVerifier<'a, Suite, NoClock, CHAIN_SIZE>,
    refused: bool,
}

impl TlsVerifier<Suite> for Verifier<'_> {
    fn set_hostname_verification(&mut self, hostname: &str) -> Result<(), TlsError> {
        self.inner.set_hostname_verification(hostname)
    }

    fn verify_certificate(
        &mut self,
        transcript: &<Suite as TlsCipherSuite>::Hash,
        cert: CertificateRef,
    ) -> Result<(), TlsError> {
        let result = self.inner.verify_certificate(transcript, cert);
        self.refused |= result.is_err();
        result
    }

    fn verify_signature(&mut self, verify: CertificateVerifyRef) -> Result<(), TlsError> {
        let result = self.inner.verify_signature(verify);
        self.refused |= result.is_err();
        result
    }
}

/// Crypto provider: the hardware RNG, and the certificate check against
/// `ca` if given (without, the server is not verified).
pub struct Provider<'a> {
    rng: HwRng,
    verifier: Option<Box<Verifier<'a>>>,
}

impl<'a> Provider<'a> {
    /// `ca`: the CA certificate (DER), or `None` to not verify the server.
    pub fn new(ca: Option<&'a [u8]>) -> Self {
        Self {
            rng: HwRng::new(),
            verifier: ca.map(|der| {
                Box::new(Verifier {
                    inner: CertVerifier::new(embedded_tls::Certificate::X509(der)),
                    refused: false,
                })
            }),
        }
    }

    /// The server's certificate (or its handshake signature) did not pass
    /// the check.
    pub fn refused(&self) -> bool {
        self.verifier.as_ref().is_some_and(|v| v.refused)
    }
}

impl CryptoProvider for Provider<'_> {
    type CipherSuite = Suite;
    type Signature = Vec<u8>;

    fn rng(&mut self) -> impl embedded_tls::CryptoRngCore {
        &mut self.rng
    }

    fn verifier(&mut self) -> Result<&mut impl TlsVerifier<Suite>, TlsError> {
        self.verifier.as_deref_mut().ok_or(TlsError::Unimplemented)
    }
}

/// The halves of a split TCP socket as one stream that can be cloned, as
/// `TlsConnection::split` needs: the clones share the halves, reads use the
/// reader and writes the writer, so the TLS reader and writer can run
/// concurrently. A clone that finds its half busy fails instead of waiting
/// (does not happen: each TLS half uses one socket half).
pub struct Shared<'s, R, W> {
    reader: &'s RefCell<R>,
    writer: &'s RefCell<W>,
}

impl<'s, R, W> Shared<'s, R, W> {
    pub fn new(reader: &'s RefCell<R>, writer: &'s RefCell<W>) -> Self {
        Self { reader, writer }
    }
}

impl<R, W> Clone for Shared<'_, R, W> {
    fn clone(&self) -> Self {
        Self {
            reader: self.reader,
            writer: self.writer,
        }
    }
}

impl<R, W> ErrorType for Shared<'_, R, W> {
    type Error = ErrorKind;
}

// The borrow is held while the half reads or writes: that is what keeps the
// other clone off it (and the reader and writer never share a half).
#[allow(clippy::await_holding_refcell_ref, reason = "see above")]
impl<R: Read, W> Read for Shared<'_, R, W> {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, ErrorKind> {
        let mut reader = self.reader.try_borrow_mut().map_err(|_| ErrorKind::Other)?;
        reader.read(buf).await.map_err(|e| e.kind())
    }
}

#[allow(clippy::await_holding_refcell_ref, reason = "see the Read impl")]
impl<R, W: Write> Write for Shared<'_, R, W> {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, ErrorKind> {
        let mut writer = self.writer.try_borrow_mut().map_err(|_| ErrorKind::Other)?;
        writer.write(buf).await.map_err(|e| e.kind())
    }

    async fn flush(&mut self) -> Result<(), ErrorKind> {
        let mut writer = self.writer.try_borrow_mut().map_err(|_| ErrorKind::Other)?;
        writer.flush().await.map_err(|e| e.kind())
    }
}
