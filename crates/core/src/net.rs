//! Which networks LinkCraft talks on.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Which peer addresses the core accepts and which interfaces it broadcasts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NetworkPolicy {
    /// Private LAN addresses only (RFC 1918, IPv4 link-local, IPv6 ULA and
    /// link-local). The Windows "Private network profile" check is added with
    /// the installer's firewall rules (issue #4); this filter stops LinkCraft
    /// answering on public addresses in the meantime.
    #[default]
    PrivateOnly,
    /// Any address, including loopback. For tests.
    Any,
}

impl NetworkPolicy {
    pub fn allows(self, ip: IpAddr) -> bool {
        match self {
            Self::Any => true,
            Self::PrivateOnly => is_private_lan(ip),
        }
    }

    /// Broadcast targets for identity packets on port `port`.
    pub(crate) fn broadcast_targets(self, port: u16) -> Vec<SocketAddr> {
        let mut targets = vec![SocketAddr::new(Ipv4Addr::BROADCAST.into(), port)];
        // On Windows a send to 255.255.255.255 leaves through one adapter only,
        // so also send to each private adapter's directed broadcast address.
        if let Ok(ifaces) = if_addrs::get_if_addrs() {
            for iface in ifaces {
                if let if_addrs::IfAddr::V4(v4) = iface.addr
                    && !v4.ip.is_loopback()
                    && self.allows(v4.ip.into())
                    && let Some(bcast) = v4.broadcast
                {
                    let target = SocketAddr::new(bcast.into(), port);
                    if !targets.contains(&target) {
                        targets.push(target);
                    }
                }
            }
        }
        targets
    }
}

fn is_private_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_lan(v4.into());
            }
            let first = v6.segments()[0];
            (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_only_accepts_lan_rejects_public_and_loopback() {
        let p = NetworkPolicy::PrivateOnly;
        for ok in [
            "192.168.1.20",
            "10.0.0.5",
            "172.16.3.4",
            "169.254.1.1",
            "fd00::1",
            "fe80::1",
            "::ffff:192.168.1.2",
        ] {
            assert!(p.allows(ok.parse().unwrap()), "{ok}");
        }
        for bad in ["8.8.8.8", "127.0.0.1", "172.32.0.1", "2001:db8::1", "::1"] {
            assert!(!p.allows(bad.parse().unwrap()), "{bad}");
        }
        assert!(NetworkPolicy::Any.allows("127.0.0.1".parse().unwrap()));
    }
}
