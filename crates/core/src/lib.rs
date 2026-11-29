//! LinkCraft core.
//!
//! Owns discovery, the TLS link, pairing and every feature plugin. The UI and
//! the CLI are thin front ends over this crate.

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
