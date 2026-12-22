//! FR — Décodage minimal d'un paquet IP jusqu'aux ports TCP/UDP.
//! EN — Minimal decoding of an IP packet down to its TCP/UDP ports.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// FR — Numéro de protocole IP de TCP.
/// EN — IP protocol number of TCP.
pub const PROTO_TCP: u8 = 6;
/// FR — Numéro de protocole IP d'UDP.
/// EN — IP protocol number of UDP.
pub const PROTO_UDP: u8 = 17;

/// FR — En-têtes utiles d'un paquet.
/// EN — Useful headers of a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecodedPacket {
    pub proto: u8,
    pub src: IpAddr,
    pub dst: IpAddr,
    pub src_port: u16,
    pub dst_port: u16,
}

/// FR — Décode un paquet commençant à l'en-tête IP, sans suivre les extensions IPv6.
/// EN — Decodes a packet starting at the IP header, without following IPv6 extensions.
pub fn decode_ip(packet: &[u8]) -> Option<DecodedPacket> {
    let version = packet.first()? >> 4;
    let (proto, src, dst, l4) = match version {
        4 => {
            if packet.len() < 20 {
                return None;
            }
            let header_len = ((packet[0] & 0x0f) as usize) * 4;
            let src = IpAddr::V4(Ipv4Addr::new(packet[12], packet[13], packet[14], packet[15]));
            let dst = IpAddr::V4(Ipv4Addr::new(packet[16], packet[17], packet[18], packet[19]));
            (packet[9], src, dst, packet.get(header_len..).unwrap_or(&[]))
        }
        6 => {
            if packet.len() < 40 {
                return None;
            }
            let mut src = [0u8; 16];
            let mut dst = [0u8; 16];
            src.copy_from_slice(&packet[8..24]);
            dst.copy_from_slice(&packet[24..40]);
            (packet[6], IpAddr::V6(Ipv6Addr::from(src)), IpAddr::V6(Ipv6Addr::from(dst)), &packet[40..])
        }
        _ => return None,
    };
    let (src_port, dst_port) = if (proto == PROTO_TCP || proto == PROTO_UDP) && l4.len() >= 4 {
        (u16::from_be_bytes([l4[0], l4[1]]), u16::from_be_bytes([l4[2], l4[3]]))
    } else {
        (0, 0)
    };
    Some(DecodedPacket { proto, src, dst, src_port, dst_port })
}

/// FR — Libellé affiché pour un protocole IP.
/// EN — Displayed label of an IP protocol.
pub fn protocol_label(proto: u8) -> &'static str {
    match proto {
        PROTO_TCP => "TCP",
        PROTO_UDP => "UDP",
        1 | 58 => "ICMP",
        _ => "Autre",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_ipv4_tcp() {
        let mut packet = vec![0u8; 20];
        packet[0] = 0x45;
        packet[9] = PROTO_TCP;
        packet[12..16].copy_from_slice(&[192, 168, 1, 10]);
        packet[16..20].copy_from_slice(&[8, 8, 8, 8]);
        packet.extend([0x1F, 0x90, 0x01, 0xBB]); // 8080 -> 443
        let decoded = decode_ip(&packet).unwrap();
        assert_eq!(decoded.proto, PROTO_TCP);
        assert_eq!((decoded.src_port, decoded.dst_port), (8080, 443));
        assert_eq!(decoded.src.to_string(), "192.168.1.10");
    }

    #[test]
    fn decodes_ipv6_udp() {
        let mut packet = vec![0u8; 40];
        packet[0] = 0x60;
        packet[6] = PROTO_UDP;
        packet[23] = 1;
        packet[39] = 2;
        packet.extend([0x00, 0x35, 0xC0, 0x00]);
        let decoded = decode_ip(&packet).unwrap();
        assert_eq!(decoded.src_port, 53);
        assert_eq!(protocol_label(decoded.proto), "UDP");
    }

    #[test]
    fn rejects_truncated_packets() {
        assert!(decode_ip(&[]).is_none());
        assert!(decode_ip(&[0x45, 0, 0]).is_none());
        assert!(decode_ip(&[0x60; 10]).is_none());
    }
}
