//! TLS for the KDE Connect link.
//!
//! Both sides present self-signed certificates. [`PeerVerifier`] accepts a
//! certificate only if
//! - its Common Name is the device ID the peer announced,
//! - it matches the pinned certificate when that device is paired, and
//! - the TLS handshake signature verifies against it (proof the peer holds the
//!   private key). This last check is what makes pinning meaningful: a
//!   certificate alone is public.

use std::sync::Arc;

use rustls::{
    DigitallySignedStruct, DistinguishedName, Error as TlsError, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{
        CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature,
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use sha2::{Digest, Sha256};

use crate::{Error, cert::LocalIdentity, store::TrustStore};

/// Message used to reject a certificate that differs from the pinned one, so
/// the caller can tell it apart from other handshake failures.
pub(crate) const PIN_MISMATCH: &str = "certificate does not match the paired certificate";

fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

#[derive(Debug)]
pub(crate) struct PeerVerifier {
    expected_device_id: String,
    pinned: Option<CertificateDer<'static>>,
    algorithms: WebPkiSupportedAlgorithms,
}

impl PeerVerifier {
    pub(crate) fn new(expected_device_id: &str, trust: &TrustStore) -> Result<Self, Error> {
        let pinned = trust
            .get(expected_device_id)
            .map(|d| d.certificate())
            .transpose()?;
        Ok(Self {
            expected_device_id: expected_device_id.to_string(),
            pinned,
            algorithms: provider().signature_verification_algorithms,
        })
    }

    fn check(&self, cert: &CertificateDer<'_>) -> Result<(), TlsError> {
        let cn = crate::cert::device_id_from_cert(cert)
            .map_err(|_| TlsError::InvalidCertificate(rustls::CertificateError::BadEncoding))?;
        if cn != self.expected_device_id {
            return Err(TlsError::General(
                "certificate Common Name does not match the announced device ID".into(),
            ));
        }
        if let Some(pinned) = &self.pinned
            && pinned.as_ref() != cert.as_ref()
        {
            return Err(TlsError::General(PIN_MISMATCH.into()));
        }
        Ok(())
    }
}

impl ServerCertVerifier for PeerVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        self.check(end_entity)
            .map(|()| ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

impl ClientCertVerifier for PeerVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, TlsError> {
        self.check(end_entity)
            .map(|()| ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// TLS client config (used when we accepted the TCP connection).
pub(crate) fn client_config(
    me: &LocalIdentity,
    verifier: PeerVerifier,
) -> Result<rustls::ClientConfig, Error> {
    rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Certificate(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_client_auth_cert(vec![me.cert.clone()], me.key())
        .map_err(|e| Error::Certificate(e.to_string()))
}

/// TLS server config (used when we opened the TCP connection). Client
/// certificates are mandatory.
pub(crate) fn server_config(
    me: &LocalIdentity,
    verifier: PeerVerifier,
) -> Result<rustls::ServerConfig, Error> {
    rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Error::Certificate(e.to_string()))?
        .with_client_cert_verifier(Arc::new(verifier))
        .with_single_cert(vec![me.cert.clone()], me.key())
        .map_err(|e| Error::Certificate(e.to_string()))
}

/// Short code both screens show while pairing, so the user can check that no
/// one is in the middle.
///
/// Per the protocol description: SHA-256 over both devices' public keys in
/// sorted order followed by the pairing timestamp as a decimal string; the
/// first 8 hex characters, upper case.
///
/// The description leaves the key encoding open. This uses the DER
/// SubjectPublicKeyInfo, compared byte-wise. It must be checked against the
/// stock Android app during the #2 acceptance test.
pub fn verification_code(
    ours: &CertificateDer<'_>,
    theirs: &CertificateDer<'_>,
    timestamp: i64,
) -> Result<String, Error> {
    let mut keys = [
        crate::cert::public_key_der(ours)?,
        crate::cert::public_key_der(theirs)?,
    ];
    keys.sort();
    let mut hash = Sha256::new();
    hash.update(&keys[0]);
    hash.update(&keys[1]);
    hash.update(timestamp.to_string().as_bytes());
    Ok(hex::encode_upper(&hash.finalize()[..4]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_code_is_symmetric_and_timestamp_bound() {
        let a = LocalIdentity::generate_in_memory("0123456789abcdef0123456789abcdef").unwrap();
        let b = LocalIdentity::generate_in_memory("fedcba9876543210fedcba9876543210").unwrap();
        let ab = verification_code(&a.cert, &b.cert, 1_764_500_000).unwrap();
        let ba = verification_code(&b.cert, &a.cert, 1_764_500_000).unwrap();
        assert_eq!(ab, ba);
        assert_eq!(ab.len(), 8);
        assert!(
            ab.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase())
        );
        assert_ne!(
            ab,
            verification_code(&a.cert, &b.cert, 1_764_500_001).unwrap()
        );
    }
}
