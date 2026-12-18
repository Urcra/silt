//! Which addresses `web_fetch` may connect to when no proxy decides for it:
//! a page the model names must not reach this machine's or its network's
//! own services.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Which addresses a fetch may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Addresses {
    /// Only addresses on the internet at large.
    Global,
    /// Loopback too: for tests against a server of their own.
    AlsoLoopback,
}

impl Addresses {
    pub fn allows(self, ip: IpAddr) -> bool {
        is_global(ip) || (self == Self::AlsoLoopback && ip.is_loopback())
    }

    /// Whether `host`, as a URL names it, is refused before it's resolved.
    pub fn refuses_name(self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self == Self::Global && (host == "localhost" || host.ends_with(".localhost"))
    }
}

/// Whether `ip` is an address on the internet at large rather than this
/// machine's, a private network's, or one set aside.
pub fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => is_global_v6(v6),
    }
}

fn is_global_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        // Shared address space for carrier-grade NAT, 100.64.0.0/10.
        || (a == 100 && (64..128).contains(&b))
        // IETF protocol assignments, 192.0.0.0/24.
        || (a == 192 && b == 0 && c == 0)
        // Documentation.
        || (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        // Benchmarking, 198.18.0.0/15.
        || (a == 198 && (b == 18 || b == 19))
        // Multicast, then reserved and broadcast.
        || a >= 224)
}

fn embedded_v4(high: u16, low: u16) -> Ipv4Addr {
    let [a, b] = high.to_be_bytes();
    let [c, d] = low.to_be_bytes();
    Ipv4Addr::new(a, b, c, d)
}

fn is_global_v6(ip: Ipv6Addr) -> bool {
    let segments = ip.segments();
    if ip.is_loopback() || ip.is_unspecified() {
        return false;
    }
    // The IPv4-mapped and -compatible forms reach the IPv4 address in them.
    if let Some(v4) = ip.to_ipv4() {
        return is_global_v4(v4);
    }
    // NAT64's well-known prefix, 64:ff9b::/96, and 6to4, 2002::/16, carry one too.
    if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_global_v4(embedded_v4(segments[6], segments[7]));
    }
    if segments[0] == 0x2002 {
        return is_global_v4(embedded_v4(segments[1], segments[2]));
    }
    !(ip.is_multicast()
        // Unique local, fc00::/7.
        || (segments[0] & 0xfe00) == 0xfc00
        // Link-local, fe80::/10, and the old site-local, fec0::/10.
        || (segments[0] & 0xffc0) == 0xfe80
        || (segments[0] & 0xffc0) == 0xfec0
        // Discard, 100::/64.
        || segments[..4] == [0x100, 0, 0, 0]
        // Teredo, 2001::/32, hides the IPv4 it reaches; documentation, 2001:db8::/32.
        || (segments[0] == 0x2001 && (segments[1] == 0 || segments[1] == 0xdb8)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(address: &str) -> bool {
        is_global(address.parse().expect("an address"))
    }

    #[test]
    fn the_internet_at_large_is_global() {
        for address in ["1.1.1.1", "93.184.215.14", "100.63.255.255", "100.128.0.1", "2606:4700::1111", "2a00:1450:4001::200e"] {
            assert!(global(address), "{address}");
        }
    }

    #[test]
    fn this_machine_its_networks_and_whats_set_aside_are_not() {
        for address in [
            "127.0.0.1",
            "127.8.9.10",
            "10.0.0.1",
            "172.16.5.4",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "100.127.255.255",
            "0.0.0.0",
            "0.1.2.3",
            "224.0.0.251",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
            "192.0.0.170",
            "192.0.2.1",
            "198.18.0.1",
            "::",
            "::1",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.1.2.3",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "2002:c0a8:101::1",
            "2001::1",
            "2001:db8::1",
            "100::1",
        ] {
            assert!(!global(address), "{address}");
        }
    }

    #[test]
    fn embedded_ipv4_that_is_global_stays_global() {
        assert!(global("::ffff:1.1.1.1"));
        assert!(global("64:ff9b::101:101"));
        assert!(global("2002:101:101::1"));
    }

    #[test]
    fn loopback_is_reached_only_when_allowed() {
        let loopback: IpAddr = "127.0.0.1".parse().expect("an address");
        let private: IpAddr = "10.0.0.1".parse().expect("an address");
        assert!(!Addresses::Global.allows(loopback));
        assert!(Addresses::AlsoLoopback.allows(loopback));
        assert!(!Addresses::AlsoLoopback.allows(private));
        assert!(Addresses::Global.refuses_name("LOCALHOST."));
        assert!(Addresses::Global.refuses_name("app.localhost"));
        assert!(!Addresses::Global.refuses_name("example.com"));
        assert!(!Addresses::AlsoLoopback.refuses_name("localhost"));
    }
}
