//! Trusted-device store: one JSON file per paired device holding the pinned
//! certificate.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
};

use rustls::pki_types::CertificateDer;
use serde::{Deserialize, Serialize};

use crate::{Error, packet::is_valid_device_id};

/// A paired device as saved on disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustedDevice {
    pub device_id: String,
    pub name: String,
    /// Pinned certificate, DER as hex.
    certificate: String,
}

impl TrustedDevice {
    pub fn new(device_id: &str, name: &str, cert: &CertificateDer<'_>) -> Self {
        Self {
            device_id: device_id.to_string(),
            name: name.to_string(),
            certificate: hex::encode(cert.as_ref()),
        }
    }

    pub fn certificate(&self) -> Result<CertificateDer<'static>, Error> {
        hex::decode(&self.certificate)
            .map(CertificateDer::from)
            .map_err(|e| Error::Certificate(format!("stored certificate: {e}")))
    }
}

/// Paired devices, cached in memory and written through to `dir`.
#[derive(Debug, Clone)]
pub struct TrustStore {
    dir: PathBuf,
    devices: Arc<RwLock<HashMap<String, TrustedDevice>>>,
}

impl TrustStore {
    pub fn open(dir: &Path) -> Result<Self, Error> {
        fs::create_dir_all(dir)?;
        let mut devices = HashMap::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            match fs::read(&path).map_err(Error::from).and_then(|b| {
                serde_json::from_slice::<TrustedDevice>(&b).map_err(Error::InvalidPacket)
            }) {
                Ok(d) if is_valid_device_id(&d.device_id) => {
                    devices.insert(d.device_id.clone(), d);
                }
                Ok(_) => {
                    tracing::warn!(path = %path.display(), "ignoring trusted device with invalid ID")
                }
                Err(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "ignoring unreadable trusted device")
                }
            }
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            devices: Arc::new(RwLock::new(devices)),
        })
    }

    pub fn get(&self, device_id: &str) -> Option<TrustedDevice> {
        self.devices.read().expect("lock").get(device_id).cloned()
    }

    pub fn is_trusted(&self, device_id: &str) -> bool {
        self.devices.read().expect("lock").contains_key(device_id)
    }

    pub fn list(&self) -> Vec<TrustedDevice> {
        let mut v: Vec<_> = self
            .devices
            .read()
            .expect("lock")
            .values()
            .cloned()
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        v
    }

    pub fn trust(&self, device: TrustedDevice) -> Result<(), Error> {
        if !is_valid_device_id(&device.device_id) {
            return Err(Error::InvalidDeviceId);
        }
        let json = serde_json::to_vec_pretty(&device).expect("serialisable");
        write_atomic(&self.path(&device.device_id), &json)?;
        self.devices
            .write()
            .expect("lock")
            .insert(device.device_id.clone(), device);
        Ok(())
    }

    /// Forget a device. Returns whether it was trusted.
    pub fn untrust(&self, device_id: &str) -> Result<bool, Error> {
        if !is_valid_device_id(device_id) {
            return Err(Error::InvalidDeviceId);
        }
        let removed = self
            .devices
            .write()
            .expect("lock")
            .remove(device_id)
            .is_some();
        match fs::remove_file(self.path(device_id)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(removed)
    }

    fn path(&self, device_id: &str) -> PathBuf {
        // device_id is validated to [a-zA-Z0-9_-], so it is safe as a file name.
        self.dir.join(format!("{device_id}.json"))
    }
}

/// Write a file via a temporary file and rename, so a crash never leaves a
/// half-written file.
pub(crate) fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), Error> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, contents)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Like [`write_atomic`], but readable only by the current user on Unix.
/// On Windows the per-user app data folder already has user-only ACLs.
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> Result<(), Error> {
    write_atomic(path, contents)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn trust_persists_and_untrust_removes() {
        let dir = tempfile::tempdir().unwrap();
        let cert = CertificateDer::from(vec![1, 2, 3]);
        let store = TrustStore::open(dir.path()).unwrap();
        store.trust(TrustedDevice::new(ID, "Phone", &cert)).unwrap();

        let reopened = TrustStore::open(dir.path()).unwrap();
        assert_eq!(reopened.get(ID).unwrap().certificate().unwrap(), cert);

        assert!(reopened.untrust(ID).unwrap());
        assert!(!reopened.untrust(ID).unwrap());
        assert!(TrustStore::open(dir.path()).unwrap().list().is_empty());
    }

    #[test]
    fn rejects_path_like_ids() {
        let dir = tempfile::tempdir().unwrap();
        let store = TrustStore::open(dir.path()).unwrap();
        let cert = CertificateDer::from(vec![1]);
        let bad = "../../../../etc/passwd_aaaaaaaaaaaaaaaaaaaaa";
        assert!(matches!(
            store.trust(TrustedDevice::new(bad, "x", &cert)),
            Err(Error::InvalidDeviceId)
        ));
        assert!(matches!(store.untrust(bad), Err(Error::InvalidDeviceId)));
    }
}
