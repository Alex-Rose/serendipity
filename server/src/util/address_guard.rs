//! Keeps the server from being used to look inside the network it runs in.
//!
//! Saving a link makes the server open it, so a link to `http://192.168.0.1/`
//! or a cloud metadata endpoint must be refused. A name counts as private if
//! *any* of its addresses is.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::LazyLock,
};

use ipnet::IpNet;
use url::{Host, Url};

static PRIVATE_RANGES: LazyLock<Vec<IpNet>> = LazyLock::new(|| {
    [
        "0.0.0.0/8",
        "10.0.0.0/8",
        "100.64.0.0/10",
        "127.0.0.0/8",
        "169.254.0.0/16",
        "172.16.0.0/12",
        "192.0.0.0/24",
        "192.168.0.0/16",
        "198.18.0.0/15",
        "224.0.0.0/3",
        "::/127",
        "fc00::/7",
        "fe80::/10",
        "ff00::/8",
    ]
    .map(|range| range.parse().expect("valid range"))
    .into()
});

fn is_private(address: IpAddr) -> bool {
    let address = embedded_ipv4(address).map_or(address, IpAddr::V4);
    PRIVATE_RANGES.iter().any(|range| range.contains(&address))
}

/// The IPv4 address reached through an IPv4-mapped (`::ffff:a.b.c.d`) or NAT64
/// (`64:ff9b::a.b.c.d`) IPv6 address.
fn embedded_ipv4(address: IpAddr) -> Option<Ipv4Addr> {
    let IpAddr::V6(v6) = address else { return None };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return Some(v4);
    }
    match v6.segments() {
        [0x64, 0xff9b, 0, 0, 0, 0, high, low] => Some(Ipv4Addr::from((u32::from(high) << 16) | u32::from(low))),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AddressGuard {
    allow_private: bool,
}

impl AddressGuard {
    pub fn new(allow_private: bool) -> Self {
        Self { allow_private }
    }

    /// Resolves a host name (or takes an IP address) to the addresses to
    /// connect to. None if it doesn't resolve or isn't allowed.
    ///
    /// Connect to exactly what this returns: looking the name up again could
    /// give a different, unchecked answer.
    pub async fn resolve(&self, host: &str, port: u16) -> Option<Vec<SocketAddr>> {
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let addresses: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await.ok()?.collect();
        let allowed = self.allow_private || !addresses.iter().any(|address| is_private(address.ip()));
        (allowed && !addresses.is_empty()).then_some(addresses)
    }

    /// Whether `url` is a web address the server may open.
    pub async fn allows(&self, url: &Url) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        match url.host() {
            None => false,
            Some(_) if self.allow_private => true,
            // No lookup needed for a literal address.
            Some(Host::Ipv4(ip)) => !is_private(ip.into()),
            Some(Host::Ipv6(ip)) => !is_private(ip.into()),
            Some(Host::Domain(name)) => self.resolve(name, url.port_or_known_default().unwrap_or(80)).await.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_private_addresses() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.31.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "::",
            "::1",
            "fd00::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "64:ff9b::a00:1",
        ] {
            assert!(is_private(private.parse().unwrap()), "{private}");
        }
        for public in ["1.1.1.1", "172.32.0.1", "192.169.0.1", "2606:4700::1111", "::ffff:1.1.1.1", "64:ff9b::101:101"]
        {
            assert!(!is_private(public.parse().unwrap()), "{public}");
        }
    }

    #[tokio::test]
    async fn refuses_private_urls_however_theyre_written() {
        let guard = AddressGuard::new(false);
        for url in [
            "http://127.0.0.1/",
            "http://localhost/",
            "http://2130706433/",
            "http://0x7f.1/",
            "http://[::1]:3000/",
            "http://[::ffff:10.0.0.1]/",
            "http://169.254.169.254/latest/meta-data",
            "ftp://1.1.1.1/",
        ] {
            assert!(!guard.allows(&url.parse().unwrap()).await, "{url}");
        }
        assert!(guard.allows(&"https://1.1.1.1/".parse().unwrap()).await);
        assert!(guard.resolve("[::1]", 80).await.is_none());
    }

    #[tokio::test]
    async fn can_allow_private_addresses() {
        let guard = AddressGuard::new(true);
        assert!(guard.allows(&"http://192.168.0.1/".parse().unwrap()).await);
        assert!(guard.resolve("127.0.0.1", 80).await.is_some());
        assert!(!guard.allows(&"file:///etc/passwd".parse().unwrap()).await);
    }
}
