use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

use ipnet::IpNet;

pub const LOCALHOST_IPV4: &str = "127.0.0.1";
pub const LOCALHOST_IPV6: &str = "::1";

/// Anonymize an IP address matching Shlink's `IpAddress::getAnonymizedCopy()`:
/// - Localhost (`127.0.0.1` / `::1`) is returned unchanged.
/// - IPv4 zeroes the last octet (`a.b.c.d` -> `a.b.c.0`).
/// - IPv6 zeroes the last 80 bits (keeps the first 48 bits / 3 hextets).
/// - Unparseable IP strings return `None`.
#[must_use]
pub fn anonymize_ip(address: &str) -> Option<String> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return None;
    }

    let parsed = IpAddr::from_str(trimmed).ok()?;
    if parsed.is_loopback() && (trimmed == LOCALHOST_IPV4 || trimmed == LOCALHOST_IPV6) {
        return Some(trimmed.to_string());
    }

    Some(match parsed {
        IpAddr::V4(v4) => {
            if v4 == Ipv4Addr::LOCALHOST {
                return Some(LOCALHOST_IPV4.to_string());
            }
            let [a, b, c, _] = v4.octets();
            Ipv4Addr::new(a, b, c, 0).to_string()
        }
        IpAddr::V6(v6) => {
            if v6 == Ipv6Addr::LOCALHOST {
                return Some(LOCALHOST_IPV6.to_string());
            }
            let [s0, s1, s2, _, _, _, _, _] = v6.segments();
            Ipv6Addr::new(s0, s1, s2, 0, 0, 0, 0, 0).to_string()
        }
    })
}

/// Checks whether a candidate string is a valid static IP, CIDR block, or IPv4 wildcard pattern.
#[must_use]
pub fn is_static_ip_cidr_or_wildcard(candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }

    if trimmed.contains('*') {
        return parse_wildcard_with_octets(trimmed, ["0", "0", "0", "0"]).is_some();
    }

    IpAddr::from_str(trimmed).is_ok() || IpNet::from_str(trimmed).is_ok()
}

/// Checks if an IP address matches any pattern in `groups` (static IP, CIDR, or wildcard).
#[must_use]
pub fn ip_matches_groups(ip: &str, groups: &[String]) -> bool {
    groups.iter().any(|group| ip_matches_pattern(ip, group))
}

/// Checks if `ip` matches `pattern` (static IP, CIDR block, or IPv4 wildcard such as `11.*.33.*`).
#[must_use]
pub fn ip_matches_pattern(ip: &str, pattern: &str) -> bool {
    let Ok(addr) = IpAddr::from_str(ip.trim()) else {
        return false;
    };
    let pat = pattern.trim();
    if pat.is_empty() {
        return false;
    }

    if pat.contains('*') {
        let IpAddr::V4(v4) = addr else {
            return false;
        };
        let octets = v4.octets();
        let parts = [
            octets[0].to_string(),
            octets[1].to_string(),
            octets[2].to_string(),
            octets[3].to_string(),
        ];
        let part_refs =
            [parts[0].as_str(), parts[1].as_str(), parts[2].as_str(), parts[3].as_str()];
        return parse_wildcard_with_octets(pat, part_refs).is_some_and(|matched| matched == v4);
    }

    if let Ok(net) = IpNet::from_str(pat) {
        return net.contains(&addr);
    }

    if let Ok(static_ip) = IpAddr::from_str(pat) {
        return static_ip == addr;
    }

    false
}

fn parse_wildcard_with_octets(pattern: &str, ip_octets: [&str; 4]) -> Option<Ipv4Addr> {
    let parts: Vec<&str> = pattern.split('.').collect();
    if parts.len() != 4 {
        return None;
    }

    let mut resolved = String::with_capacity(15);
    for (idx, part) in parts.iter().enumerate() {
        if idx > 0 {
            resolved.push('.');
        }
        if *part == "*" {
            resolved.push_str(ip_octets[idx]);
        } else {
            resolved.push_str(part);
        }
    }

    Ipv4Addr::from_str(&resolved).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anonymizes_ipv4_and_ipv6_preserving_localhost() {
        assert_eq!(anonymize_ip("127.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(anonymize_ip("::1").as_deref(), Some("::1"));
        assert_eq!(anonymize_ip("1.2.3.4").as_deref(), Some("1.2.3.0"));
        assert_eq!(
            anonymize_ip("2001:db8:85a3:8d3:1319:8a2e:370:7348").as_deref(),
            Some("2001:db8:85a3::")
        );
        assert_eq!(anonymize_ip("not-an-ip"), None);
    }

    #[test]
    fn validates_static_ip_cidr_and_wildcard() {
        assert!(!is_static_ip_cidr_or_wildcard(""));
        assert!(!is_static_ip_cidr_or_wildcard("invalid"));
        assert!(is_static_ip_cidr_or_wildcard("1.2.3.4"));
        assert!(!is_static_ip_cidr_or_wildcard("456.2.385.4"));
        assert!(is_static_ip_cidr_or_wildcard("192.168.1.0/24"));
        assert!(is_static_ip_cidr_or_wildcard("1.2.*.*"));
        assert!(is_static_ip_cidr_or_wildcard("1.2.*.1"));
        assert!(is_static_ip_cidr_or_wildcard("11.*.33.*"));
        assert!(is_static_ip_cidr_or_wildcard("2001:db8::/32"));
    }

    #[test]
    fn matches_ip_patterns_accurately() {
        assert!(ip_matches_pattern("1.2.3.4", "1.2.3.4"));
        assert!(!ip_matches_pattern("4.3.2.1", "1.2.3.4"));
        assert!(ip_matches_pattern("192.168.1.35", "192.168.1.0/24"));
        assert!(!ip_matches_pattern("1.2.3.4", "192.168.1.0/24"));
        assert!(ip_matches_pattern("192.168.1.35", "192.168.1.*"));
        assert!(ip_matches_pattern("11.99.33.44", "11.*.33.*"));
        assert!(!ip_matches_pattern("11.99.34.44", "11.*.33.*"));
        assert!(ip_matches_pattern("2001:db8::1", "2001:db8::/32"));
    }
}
