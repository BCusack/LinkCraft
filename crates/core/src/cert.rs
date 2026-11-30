//! This device's certificate and the helpers for reading peer certificates.
//!
//! KDE Connect uses self-signed certificates whose Common Name is the device
//! ID. Trust comes from pinning the peer's certificate at pairing, not from a
//! CA.

use std::{fs, path::Path};

use rcgen::{CertificateParams, DistinguishedName, DnType, IsCa, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject};
use time::{Duration, OffsetDateTime};

use crate::Error;

const CERT_FILE: &str = "certificate.pem";
const KEY_FILE: &str = "private_key.pem";

/// This device's identity: device ID plus the certificate and key that prove it.
#[derive(Debug)]
pub struct LocalIdentity {
    pub device_id: String,
    pub cert: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl Clone for LocalIdentity {
    fn clone(&self) -> Self {
        Self {
            device_id: self.device_id.clone(),
            cert: self.cert.clone(),
            key: self.key.clone_key(),
        }
    }
}

impl LocalIdentity {
    /// Load the identity from `dir`, creating a new one on first run.
    pub fn load_or_create(dir: &Path) -> Result<Self, Error> {
        let cert_path = dir.join(CERT_FILE);
        let key_path = dir.join(KEY_FILE);
        if cert_path.exists() && key_path.exists() {
            let cert = CertificateDer::from_pem_file(&cert_path)
                .map_err(|e| Error::Certificate(format!("{}: {e}", cert_path.display())))?;
            let key = PrivateKeyDer::from_pem_file(&key_path)
                .map_err(|e| Error::Certificate(format!("{}: {e}", key_path.display())))?;
            let device_id = device_id_from_cert(&cert)?;
            return Ok(Self {
                device_id,
                cert,
                key,
            });
        }
        let device_id = uuid::Uuid::new_v4().simple().to_string();
        Self::create_with_id(dir, &device_id)
    }

    /// Create and save a new certificate and key for `device_id` in `dir`,
    /// replacing any existing ones.
    pub fn create_with_id(dir: &Path, device_id: &str) -> Result<Self, Error> {
        if !crate::packet::is_valid_device_id(device_id) {
            return Err(Error::InvalidDeviceId);
        }
        let (cert_pem, key_pem) = generate(device_id)?;
        fs::create_dir_all(dir)?;
        crate::store::write_private(&dir.join(KEY_FILE), key_pem.as_bytes())?;
        crate::store::write_atomic(&dir.join(CERT_FILE), cert_pem.as_bytes())?;
        Self::load_or_create(dir)
    }

    /// Create a fresh identity with the given device ID, without saving it.
    /// Used by tests that need a second certificate for the same device.
    pub fn generate_in_memory(device_id: &str) -> Result<Self, Error> {
        let (cert_pem, key_pem) = generate(device_id)?;
        let cert = CertificateDer::from_pem_slice(cert_pem.as_bytes())
            .map_err(|e| Error::Certificate(e.to_string()))?;
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
            .map_err(|e| Error::Certificate(e.to_string()))?;
        Ok(Self {
            device_id: device_id.to_string(),
            cert,
            key,
        })
    }

    pub(crate) fn key(&self) -> PrivateKeyDer<'static> {
        self.key.clone_key()
    }
}

/// Self-signed ECDSA P-256 certificate, CN = device ID, valid from a year ago
/// (to tolerate clock skew) for ten years.
fn generate(device_id: &str) -> Result<(String, String), Error> {
    let mut params = CertificateParams::default();
    params.is_ca = IsCa::ExplicitNoCa;
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, device_id);
    dn.push(DnType::OrganizationName, "KDE");
    dn.push(DnType::OrganizationalUnitName, "KDE Connect");
    params.distinguished_name = dn;
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::days(365);
    params.not_after = now + Duration::days(3650);
    let key = KeyPair::generate().map_err(|e| Error::Certificate(e.to_string()))?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| Error::Certificate(e.to_string()))?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// The device ID a certificate claims (its Common Name).
pub fn device_id_from_cert(cert: &CertificateDer<'_>) -> Result<String, Error> {
    let (_, parsed) =
        x509_parser::parse_x509_certificate(cert).map_err(|e| Error::Certificate(e.to_string()))?;
    parsed
        .subject()
        .iter_common_name()
        .next()
        .and_then(|cn| cn.as_str().ok())
        .map(str::to_string)
        .ok_or_else(|| Error::Certificate("certificate has no Common Name".into()))
}

/// The certificate's SubjectPublicKeyInfo, DER-encoded.
pub fn public_key_der(cert: &CertificateDer<'_>) -> Result<Vec<u8>, Error> {
    let (_, parsed) =
        x509_parser::parse_x509_certificate(cert).map_err(|e| Error::Certificate(e.to_string()))?;
    Ok(parsed.public_key().raw.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_then_reloads_the_same_identity() {
        let dir = tempfile::tempdir().unwrap();
        let a = LocalIdentity::load_or_create(dir.path()).unwrap();
        let b = LocalIdentity::load_or_create(dir.path()).unwrap();
        assert_eq!(a.device_id, b.device_id);
        assert_eq!(a.cert, b.cert);
        assert!(crate::packet::is_valid_device_id(&a.device_id));
        assert!(!a.device_id.contains(['-', '_']));
    }

    #[test]
    fn common_name_is_device_id() {
        let id = LocalIdentity::generate_in_memory("0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(device_id_from_cert(&id.cert).unwrap(), id.device_id);
        assert!(!public_key_der(&id.cert).unwrap().is_empty());
    }
}
