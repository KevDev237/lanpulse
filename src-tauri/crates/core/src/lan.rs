//! FR — Reconnaît le trafic qui reste sur le réseau local, et les applications dont la
//!      consommation vient surtout de là : leurs transferts ne passent pas par Internet.
//! EN — Recognises traffic that stays on the local network, and the applications whose
//!      usage mostly comes from it: their transfers do not go through the Internet.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// FR — Volume local à partir duquel une application est signalée (20 Mio).
/// EN — Local volume from which an application is reported (20 MiB).
pub const LOCAL_NOTICE_MIN_BYTES: u64 = 20 * 1024 * 1024;

/// FR — Vrai si l'adresse appartient au réseau local : plages privées, lien local,
///      diffusion et multidiffusion. Les adresses partagées des opérateurs (100.64/10)
///      et les VPN qui s'en servent restent comptées comme Internet.
/// EN — True when the address belongs to the local network: private ranges, link-local,
///      broadcast and multicast. Carrier shared addresses (100.64/10) and the VPNs using
///      them still count as Internet.
pub fn is_local_address(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => is_local_v4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => is_local_v4(v4),
            None => is_local_v6(v6),
        },
    }
}

fn is_local_v4(address: Ipv4Addr) -> bool {
    address.is_private() || address.is_link_local() || address.is_broadcast() || address.is_multicast()
}

fn is_local_v6(address: Ipv6Addr) -> bool {
    let first = address.segments()[0];
    // fe80::/10 lien local, fc00::/7 adresses uniques locales, ff00::/8 multidiffusion
    (first & 0xffc0) == 0xfe80 || (first & 0xfe00) == 0xfc00 || address.is_multicast()
}

/// FR — Lit l'adresse d'un point de connexion `nettop` : `192.168.1.4:445`,
///      `fe80::1%en0.445`, `[fd00::2]:22`. Retourne `None` pour `*:*` ou `*.*`.
/// EN — Reads the address of a `nettop` endpoint: `192.168.1.4:445`, `fe80::1%en0.445`,
///      `[fd00::2]:22`. Returns `None` for `*:*` or `*.*`.
pub fn parse_endpoint(endpoint: &str) -> Option<IpAddr> {
    let endpoint = endpoint.trim();
    if let Some(rest) = endpoint.strip_prefix('[') {
        return parse_host(rest.split_once(']')?.0);
    }
    if let Some(address) = parse_host(endpoint) {
        return Some(address);
    }
    for separator in [':', '.'] {
        if let Some((host, port)) = endpoint.rsplit_once(separator) {
            if port.chars().all(|c| c.is_ascii_digit() || c == '*') {
                if let Some(address) = parse_host(host) {
                    return Some(address);
                }
            }
        }
    }
    None
}

fn parse_host(host: &str) -> Option<IpAddr> {
    let host = host.split_once('%').map_or(host, |(address, _scope)| address);
    host.parse().ok()
}

/// FR — Vrai si la consommation d'une application vient surtout du réseau local :
///      au moins 20 Mio échangés en local, et plus de la moitié de son trafic.
/// EN — True when an application's usage mostly comes from the local network: at least
///      20 MiB exchanged locally, and more than half of its traffic.
pub fn is_mostly_local(local_bytes: u64, total_bytes: u64) -> bool {
    local_bytes >= LOCAL_NOTICE_MIN_BYTES && local_bytes.saturating_mul(2) > total_bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(text: &str) -> bool {
        is_local_address(text.parse().unwrap())
    }

    #[test]
    fn private_link_local_and_multicast_are_local() {
        for address in ["192.168.1.40", "10.0.0.8", "172.16.4.1", "172.31.255.1", "169.254.3.3", "224.0.0.251", "255.255.255.255", "fe80::1", "fd12::4", "ff02::fb", "::ffff:192.168.1.9"] {
            assert!(local(address), "{address}");
        }
    }

    #[test]
    fn public_and_carrier_addresses_are_internet() {
        for address in ["17.57.146.184", "172.64.155.209", "172.32.0.1", "100.64.1.2", "8.8.8.8", "2a00:1450:4007::200e", "::ffff:8.8.8.8"] {
            assert!(!local(address), "{address}");
        }
    }

    #[test]
    fn reads_nettop_endpoints() {
        assert_eq!(parse_endpoint("192.168.1.40:445"), Some("192.168.1.40".parse().unwrap()));
        assert_eq!(parse_endpoint("fe80::1c2b%en0.49152"), Some("fe80::1c2b".parse().unwrap()));
        assert_eq!(parse_endpoint("2a00:1450:4007::200e.443"), Some("2a00:1450:4007::200e".parse().unwrap()));
        assert_eq!(parse_endpoint("[fd00::2]:22"), Some("fd00::2".parse().unwrap()));
        assert_eq!(parse_endpoint("*:*"), None);
        assert_eq!(parse_endpoint("*.*"), None);
    }

    #[test]
    fn notice_needs_volume_and_majority() {
        assert!(is_mostly_local(LOCAL_NOTICE_MIN_BYTES, LOCAL_NOTICE_MIN_BYTES + 1));
        assert!(!is_mostly_local(LOCAL_NOTICE_MIN_BYTES - 1, LOCAL_NOTICE_MIN_BYTES));
        assert!(!is_mostly_local(LOCAL_NOTICE_MIN_BYTES, LOCAL_NOTICE_MIN_BYTES * 2));
    }
}
