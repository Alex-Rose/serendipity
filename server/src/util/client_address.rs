//! Who's really asking, behind reverse proxies.
//!
//! A proxy passes on the client's address and scheme in `X-Forwarded-*`
//! headers, but anyone can send those, so they only count when they come from
//! a proxy the host said to trust (`TRUST_PROXY`).

use std::{
    net::{IpAddr, SocketAddr},
    str::FromStr,
};

use ipnet::IpNet;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TrustProxy {
    /// Ignore forwarded headers.
    #[default]
    None,
    /// Believe everything; only safe when nothing can reach the server directly.
    All,
    /// This many proxies in front of the server.
    Hops(usize),
    /// Proxies at these addresses.
    Networks(Vec<IpNet>),
}

impl TrustProxy {
    /// Parses "true", a hop count, or a comma-separated list of addresses,
    /// subnets, and the names `loopback`, `linklocal` and `uniquelocal`.
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("false") {
            return Ok(Self::None);
        }
        if value.eq_ignore_ascii_case("true") {
            return Ok(Self::All);
        }
        if let Ok(hops) = value.parse() {
            return Ok(Self::Hops(hops));
        }
        let mut networks = Vec::new();
        for item in value.split(',').map(str::trim).filter(|item| !item.is_empty()) {
            let ranges: &[&str] = match item {
                "loopback" => &["127.0.0.1/8", "::1/128"],
                "linklocal" => &["169.254.0.0/16", "fe80::/10"],
                "uniquelocal" => &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"],
                other => &[other],
            };
            for range in ranges {
                let network = IpNet::from_str(range).or_else(|_| IpAddr::from_str(range).map(IpNet::from));
                networks.push(network.map_err(|_| anyhow::anyhow!("\"{item}\" isn't an address or subnet"))?);
            }
        }
        Ok(Self::Networks(networks))
    }

    /// Whether to believe what the machine `hop` steps away says.
    fn trusts(&self, address: IpAddr, hop: usize) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Hops(hops) => hop < *hops,
            Self::Networks(networks) => networks.iter().any(|network| network.contains(&address)),
        }
    }

    /// Whether to believe forwarded headers from the directly connected `peer`.
    pub fn trusts_peer(&self, peer: IpAddr) -> bool {
        self.trusts(peer.to_canonical(), 0)
    }

    /// The client's address: starting from the connected peer, follows
    /// `X-Forwarded-For` backwards for as long as each machine is trusted.
    pub fn client_ip(&self, peer: IpAddr, forwarded_for: &str) -> IpAddr {
        let mut current = peer.to_canonical();
        for (hop, entry) in forwarded_for.rsplit(',').enumerate() {
            if !self.trusts(current, hop) {
                break;
            }
            match parse_address(entry.trim()) {
                Some(address) => current = address.to_canonical(),
                None => break,
            }
        }
        current
    }
}

/// Reads an address that may come with a port, as some proxies write it:
/// `1.2.3.4`, `1.2.3.4:5678`, `::1`, `[::1]` or `[::1]:5678`.
fn parse_address(entry: &str) -> Option<IpAddr> {
    let bare = entry.strip_prefix('[').and_then(|entry| entry.strip_suffix(']')).unwrap_or(entry);
    bare.parse().ok().or_else(|| entry.parse::<SocketAddr>().ok().map(|address| address.ip()))
}

/// The first value of a comma-separated forwarded header.
pub fn first_value(header: &str) -> &str {
    header.split_once(',').map_or(header, |(first, _)| first).trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(trust: &str, peer: &str, forwarded: &str) -> String {
        TrustProxy::parse(trust).unwrap().client_ip(peer.parse().unwrap(), forwarded).to_string()
    }

    #[test]
    fn ignores_the_header_unless_told_to_trust() {
        assert_eq!(client("", "203.0.113.9", "1.2.3.4"), "203.0.113.9");
        assert_eq!(client("loopback", "203.0.113.9", "1.2.3.4"), "203.0.113.9");
    }

    #[test]
    fn follows_trusted_proxies_only() {
        assert_eq!(client("loopback", "127.0.0.1", "1.2.3.4"), "1.2.3.4");
        assert_eq!(client("loopback", "::ffff:127.0.0.1", "1.2.3.4"), "1.2.3.4");
        // The first entry was made up by the client: 1.2.3.4 isn't a proxy of ours.
        assert_eq!(client("loopback", "127.0.0.1", "6.6.6.6, 1.2.3.4"), "1.2.3.4");
        assert_eq!(client("loopback, 10.0.0.0/8", "127.0.0.1", "1.2.3.4, 10.0.0.2"), "1.2.3.4");
        assert_eq!(client("1", "10.0.0.1", "6.6.6.6, 1.2.3.4"), "1.2.3.4");
        assert_eq!(client("2", "10.0.0.1", "1.2.3.4, 10.0.0.2"), "1.2.3.4");
        assert_eq!(client("true", "10.0.0.1", "1.2.3.4, 5.6.7.8"), "1.2.3.4");
    }

    #[test]
    fn accepts_ports() {
        for (entry, ip) in
            [("1.2.3.4:5678", "1.2.3.4"), ("[2001:db8::1]:5678", "2001:db8::1"), ("[2001:db8::1]", "2001:db8::1")]
        {
            assert_eq!(client("loopback", "127.0.0.1", entry), ip);
        }
        assert_eq!(client("loopback", "127.0.0.1", "2001:db8::1"), "2001:db8::1");
        assert_eq!(client("loopback", "127.0.0.1", "1.2.3.4:x"), "127.0.0.1");
    }

    #[test]
    fn survives_nonsense() {
        assert_eq!(client("true", "10.0.0.1", ""), "10.0.0.1");
        assert_eq!(client("true", "10.0.0.1", "1.2.3.4, <script>"), "10.0.0.1");
        assert!(TrustProxy::parse("loopback, nope").is_err());
        assert_eq!(first_value("https, http"), "https");
    }
}
