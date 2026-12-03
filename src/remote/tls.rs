//! TLS for FTPS, WebDAV and S3: the system's trusted roots, plus the
//! certificates the user has chosen to trust for a host (a self-signed
//! FTPS server is common).
//!
//! A certificate the roots refuse is not accepted silently. The handshake
//! fails, the refusal is kept in [`Tls::take_rejection`], and the backend
//! asks the user through [`ask_to_trust`]; a yes is remembered and the
//! connection is made again.

use std::sync::{Arc, Mutex, OnceLock};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};

use super::{Console, Error, Prompter, Result};
use crate::i18n::{i18n, i18n_f};

/// A certificate the handshake turned down.
#[derive(Clone, Debug)]
pub struct Rejected {
    pub fingerprint: String,
    pub reason: String,
}

/// A client configuration for one host, and what its verifier refused.
#[derive(Clone)]
pub struct Tls {
    pub config: Arc<ClientConfig>,
    rejected: Arc<Mutex<Option<Rejected>>>,
}

impl Tls {
    /// The configuration for `host`. `verify` false accepts any
    /// certificate (the site's "Verify certificates" switch turned off).
    pub fn for_host(host: &str, verify: bool) -> Tls {
        let provider = provider();
        let rejected = Arc::new(Mutex::new(None));
        let inner = WebPkiServerVerifier::builder_with_provider(roots(), provider.clone())
            .build()
            .expect("the root store is not empty");
        let verifier = Arc::new(PinningVerifier {
            inner,
            pinned: pinned_for(host),
            verify,
            rejected: rejected.clone(),
            provider: provider.clone(),
        });
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("the ring provider supports the default versions")
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        Tls {
            config: Arc::new(config),
            rejected,
        }
    }

    pub fn connector(&self) -> tokio_rustls::TlsConnector {
        tokio_rustls::TlsConnector::from(self.config.clone())
    }

    /// What the last handshake refused, if it refused a certificate.
    pub fn take_rejection(&self) -> Option<Rejected> {
        self.rejected.lock().ok()?.take()
    }
}

/// The server name a handshake is made for.
pub fn server_name(host: &str) -> Result<ServerName<'static>> {
    ServerName::try_from(host.to_string())
        .map_err(|_| Error::connection(i18n_f("“{host}” is not a valid server name.", &[("host", host)])))
}

/// Ask the user whether to trust a refused certificate; a yes is
/// remembered for the host. True means connect again.
pub async fn ask_to_trust(
    host: &str,
    rejected: &Rejected,
    prompter: &dyn Prompter,
    console: &Console,
) -> bool {
    console.error(i18n_f(
        "The certificate was not accepted: {reason}",
        &[("reason", &rejected.reason)],
    ));
    console.info(i18n_f(
        "Certificate fingerprint (SHA-256): {fp}",
        &[("fp", &rejected.fingerprint)],
    ));
    if !prompter
        .confirm_certificate(host, &rejected.fingerprint, &rejected.reason)
        .await
    {
        return false;
    }
    remember(host, &rejected.fingerprint);
    console.info(i18n("Certificate trusted for this server"));
    true
}

fn provider() -> Arc<CryptoProvider> {
    static P: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    P.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider()))
        .clone()
}

/// The system's roots, with Mozilla's bundled ones as a floor for a system
/// that has none readable (some Flatpak and container setups).
fn roots() -> Arc<RootCertStore> {
    static R: OnceLock<Arc<RootCertStore>> = OnceLock::new();
    R.get_or_init(|| {
        let mut store = RootCertStore::empty();
        let native = rustls_native_certs::load_native_certs();
        let (added, _) = store.add_parsable_certificates(native.certs);
        if added == 0 {
            store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        }
        tracing::debug!("TLS roots: {} from the system", added);
        Arc::new(store)
    })
    .clone()
}

/// A certificate's SHA-256 fingerprint, as colon-separated hex pairs.
pub fn fingerprint(cert: &[u8]) -> String {
    Sha256::digest(cert)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn trust_file() -> std::path::PathBuf {
    crate::paths::data_dir().join("trusted-certificates")
}

/// The fingerprints trusted for `host`.
fn pinned_for(host: &str) -> Vec<String> {
    std::fs::read_to_string(trust_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' '))
        .filter(|(h, _)| h.eq_ignore_ascii_case(host))
        .map(|(_, fp)| fp.trim().to_string())
        .collect()
}

fn remember(host: &str, fp: &str) {
    let mut text = std::fs::read_to_string(trust_file()).unwrap_or_default();
    text.push_str(&format!("{host} {fp}\n"));
    if let Err(e) = crate::paths::write_atomic(&trust_file(), text.as_bytes()) {
        tracing::warn!("could not save the trusted certificate: {e}");
    }
}

/// Every trusted certificate, as (host, fingerprint), for Settings.
pub fn trusted_list() -> Vec<(String, String)> {
    std::fs::read_to_string(trust_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(h, f)| (h.to_string(), f.trim().to_string()))
        .collect()
}

/// Forget a trusted certificate.
pub fn forget(host: &str, fp: &str) {
    let text: String = std::fs::read_to_string(trust_file())
        .unwrap_or_default()
        .lines()
        .filter(|l| l.split_once(' ') != Some((host, fp)))
        .map(|l| format!("{l}\n"))
        .collect();
    let _ = crate::paths::write_atomic(&trust_file(), text.as_bytes());
}

#[derive(Debug)]
struct PinningVerifier {
    inner: Arc<WebPkiServerVerifier>,
    pinned: Vec<String>,
    verify: bool,
    rejected: Arc<Mutex<Option<Rejected>>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinningVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let fp = fingerprint(end_entity.as_ref());
        if !self.verify || self.pinned.iter().any(|p| p == &fp) {
            return Ok(ServerCertVerified::assertion());
        }
        match self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp, now)
        {
            Ok(v) => Ok(v),
            Err(e) => {
                if let Ok(mut slot) = self.rejected.lock() {
                    *slot = Some(Rejected {
                        fingerprint: fp,
                        reason: describe(&e),
                    });
                }
                Err(e)
            }
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// A certificate error in words a user can act on.
fn describe(e: &rustls::Error) -> String {
    use rustls::CertificateError as C;
    match e {
        rustls::Error::InvalidCertificate(c) => match c {
            C::UnknownIssuer => i18n("It is self-signed or issued by an unknown authority."),
            C::Expired | C::ExpiredContext { .. } => i18n("It has expired."),
            C::NotValidYet | C::NotValidYetContext { .. } => i18n("It is not valid yet."),
            C::NotValidForName | C::NotValidForNameContext { .. } => {
                i18n("It was issued for a different server name.")
            }
            C::Revoked => i18n("It has been revoked."),
            // `openssl req -x509` makes a CA certificate and serves it as
            // the server's own: the usual shape of a self-signed server.
            C::Other(o) if format!("{o:?}").contains("CaUsedAsEndEntity") => {
                i18n("It is self-signed or issued by an unknown authority.")
            }
            other => format!("{other:?}"),
        },
        other => other.to_string(),
    }
}
