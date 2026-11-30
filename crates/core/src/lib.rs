//! LinkCraft core.
//!
//! Owns discovery, the TLS link, pairing and every feature plugin. The UI and
//! the CLI are thin front ends over this crate: they start a [`Core`], send it
//! commands and listen to its [`CoreEvent`]s.

pub mod cert;
mod net;
#[allow(unsafe_code)] // Win32 clipboard calls; each block has a SAFETY note.
mod os_clipboard;
pub mod packet;
mod runtime;
pub mod store;
pub mod tls;

pub use crate::net::NetworkPolicy;
pub use crate::packet::{Battery, Notification};
pub use crate::runtime::{Core, CoreConfig, CoreEvent, DeviceSummary};

/// KDE Connect protocol version LinkCraft speaks.
pub const PROTOCOL_VERSION: u32 = 8;

/// UDP port used for identity broadcasts.
pub const DISCOVERY_PORT: u16 = 1716;

/// TCP port range tried for the main connection.
pub const TCP_PORT_RANGE: std::ops::RangeInclusive<u16> = 1716..=1764;

/// Version of this crate, for display in the CLI and UI.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Errors from the core. Messages never include packet contents.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid packet: {0}")]
    InvalidPacket(serde_json::Error),
    #[error("packet larger than the 1 MiB limit")]
    PacketTooLarge,
    #[error("certificate error: {0}")]
    Certificate(String),
    #[error("invalid device ID")]
    InvalidDeviceId,
    #[error("device {0} is not connected")]
    NotConnected(String),
    #[error("device {0} is not paired")]
    NotPaired(String),
    #[error("pairing: {0}")]
    Pairing(String),
    #[error("handshake failed: {0}")]
    Handshake(String),
    #[error("clipboard text larger than the 256 KiB limit")]
    ClipboardTooLarge,
    #[error("no free TCP port in {0}..={1}")]
    NoFreePort(u16, u16),
}

pub(crate) fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub(crate) fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_port_is_in_tcp_range() {
        assert!(TCP_PORT_RANGE.contains(&DISCOVERY_PORT));
    }

    #[test]
    fn version_is_set() {
        assert!(!version().is_empty());
    }
}
