//! HTTPS for the plugins' HTTP handlers of the game port (`soulshale.network` 1.8): the
//! operator's certificate and the handshake.
//!
//! [`SharedHttpTls`] holds the certificate new connections get; the server sets it at the start
//! and at a config reload. Without one the game port does not know TLS at all.
//!
//! Errors never quote the key's file, nor the path set for it: somebody may have put the key
//! itself there.

use std::io::Read;
use std::path::Path;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_rustls::server::TlsStream;
use x509_cert::der::Decode as _;
use x509_cert::time::Time;

/// Bytes of a certificate or key file at most.
pub const MAX_PEM_BYTES: u64 = 1 << 20;
/// Encrypted bytes a connection keeps that the client has not taken yet: what it has to take
/// within the idle time anyway, so the last of them are not cut off either.
const MAX_UNSENT: usize = super::MIN_WINDOW_BYTES;
/// How long before its end a certificate is worth a warning ([`HttpTls::ending`]).
const ENDS_SOON: Duration = Duration::from_hours(14 * 24);

/// A certificate with its key, ready for handshakes.
#[derive(Clone)]
pub struct HttpTls {
    acceptor: tokio_rustls::TlsAcceptor,
    /// When the server's own certificate (the first of the chain) ends.
    pub(crate) ends: Option<Time>,
}

impl std::fmt::Debug for HttpTls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTls").finish_non_exhaustive()
    }
}

/// The certificate the game port uses now, if any; clones share it. A connection keeps the one
/// it started with.
#[derive(Clone, Debug, Default)]
pub struct SharedHttpTls(Arc<RwLock<Option<HttpTls>>>);

impl From<Option<HttpTls>> for SharedHttpTls {
    fn from(tls: Option<HttpTls>) -> Self {
        Self(Arc::new(RwLock::new(tls)))
    }
}

impl SharedHttpTls {
    /// Sets the certificate of the connections from now on; none turns HTTPS off.
    pub fn set(&self, tls: Option<HttpTls>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = tls;
    }

    /// The certificate of a new connection.
    pub fn get(&self) -> Option<HttpTls> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

#[allow(
    deprecated,
    reason = "newer rustls deprecates the ring provider for lacking post-quantum key exchange; \
              matches the existing ring provider used by soulshale-net"
)]
fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The content of the file `path`; links are followed (certbot's `live` folder).
fn read_pem(path: &Path) -> Result<Vec<u8>, String> {
    // Looked at before it is opened: opening a named pipe would wait for a writer.
    let meta = soulshale_platform::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("it is not a file".into());
    }
    let file = soulshale_platform::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_PEM_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_PEM_BYTES {
        return Err(format!("it is larger than {MAX_PEM_BYTES} bytes"));
    }
    Ok(bytes)
}

impl HttpTls {
    /// Loads a certificate chain and its private key from PEM files.
    pub fn load_pem(cert: &Path, key: &Path) -> Result<Self, String> {
        let cert_pem = read_pem(cert).map_err(|e| {
            format!(
                "cannot read the certificate of network.tls-cert ({}): {e}",
                cert.display()
            )
        })?;
        let key_pem =
            read_pem(key).map_err(|e| format!("cannot read the file of network.tls-key: {e}"))?;
        Self::from_pem_slices(&cert_pem, &key_pem)
    }

    /// The same from the files' contents.
    pub(crate) fn from_pem_slices(cert_pem: &[u8], key_pem: &[u8]) -> Result<Self, String> {
        // The parser's errors quote lines of the file, which may hold a key: not passed on.
        let certs = CertificateDer::pem_slice_iter(cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| "the file of network.tls-cert is not a valid PEM file".to_owned())?;
        if certs.is_empty() {
            return Err("the file of network.tls-cert holds no PEM certificate".into());
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|_| {
            "the file of network.tls-key holds no PEM private key without a password".to_owned()
        })?;
        let ends = certs
            .first()
            .and_then(|own| x509_cert::Certificate::from_der(own).ok())
            .map(|own| own.tbs_certificate().validity().not_after);
        let mut config = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| format!("TLS configuration failed: {e}"))?
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| {
                format!("network.tls-cert and network.tls-key cannot be used together: {e}")
            })?;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            acceptor: tokio_rustls::TlsAcceptor::from(Arc::new(config)),
            ends,
        })
    }

    /// What to tell the operator when the certificate is over at `now` (since the Unix epoch) or
    /// ends within two weeks.
    pub fn ending(&self, now: Duration) -> Option<String> {
        let ends = self.ends?;
        let left = ends.to_unix_duration().checked_sub(now);
        let verb = match left {
            None => "ended",
            Some(left) if left <= ENDS_SOON => "ends",
            Some(_) => return None,
        };
        Some(format!(
            "The certificate for HTTPS (network.tls-cert) {verb} on {ends}: browsers refuse it \
             after that. Renew it, then run /soulshale reload config"
        ))
    }

    /// Completes the handshake on a connection of the game port.
    pub(crate) async fn accept<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
    ) -> std::io::Result<TlsStream<S>> {
        self.acceptor
            .accept_with(stream, |tls| tls.set_buffer_limit(Some(MAX_UNSENT)))
            .await
    }
}
