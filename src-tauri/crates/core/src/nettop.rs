//! FR — Lecture de la sortie de `nettop` (macOS), seule source par processus sans droits.
//!      Le premier échantillon contient des cumuls, les suivants des écarts.
//! EN — Reads the output of `nettop` (macOS), the only per-process source needing no rights.
//!      The first sample holds cumulated values, the next ones hold deltas.

/// FR — Arguments de `nettop` : mode delta CSV, hors boucle locale, une mesure par seconde.
/// EN — `nettop` arguments: CSV delta mode, loopback excluded, one measure per second.
pub const NETTOP_ARGS: [&str; 12] =
    ["-n", "-d", "-x", "-c", "-t", "external", "-J", "bytes_in,bytes_out", "-s", "1", "-L", "0"];

/// FR — Ligne reconnue dans la sortie de `nettop`. Une connexion suit toujours la ligne de
///      son processus ; `local` indique que l'autre extrémité est sur le réseau local.
/// EN — Recognised line of the `nettop` output. A connection always follows the line of its
///      process; `local` tells that the other end is on the local network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NettopLine {
    Header,
    Process { pid: u32, name: String, rx: u64, tx: u64 },
    Socket { proto: String, local: bool, rx: u64, tx: u64 },
    Ignored,
}

/// FR — Analyse une ligne ; les colonnes sont lues depuis la droite car le nom peut contenir des virgules.
/// EN — Parses one line; columns are read from the right because the name may hold commas.
pub fn parse_line(line: &str) -> NettopLine {
    let line = line.trim_end();
    if line.starts_with("time,") {
        return NettopLine::Header;
    }
    // La ligne finit par une seule virgule ; les colonnes vides qui la précèdent comptent.
    let mut columns = line.strip_suffix(',').unwrap_or(line).rsplitn(3, ',');
    let (Some(tx), Some(rx), Some(head)) = (columns.next(), columns.next(), columns.next()) else {
        return NettopLine::Ignored;
    };
    let (Some(rx), Some(tx)) = (parse_count(rx), parse_count(tx)) else {
        return NettopLine::Ignored;
    };
    let Some((_, label)) = head.split_once(',') else {
        return NettopLine::Ignored;
    };
    if let Some(proto) = socket_protocol(label) {
        return NettopLine::Socket { proto: proto.to_string(), local: remote_is_local(label), rx, tx };
    }
    match label.rsplit_once('.') {
        Some((name, pid)) if !name.is_empty() => match pid.parse() {
            Ok(pid) => NettopLine::Process { pid, name: name.to_string(), rx, tx },
            Err(_) => NettopLine::Ignored,
        },
        _ => NettopLine::Ignored,
    }
}

fn parse_count(value: &str) -> Option<u64> {
    if value.is_empty() {
        Some(0)
    } else {
        value.parse().ok()
    }
}

fn socket_protocol(label: &str) -> Option<&'static str> {
    match label.split(' ').next()? {
        "tcp4" | "tcp6" => Some("TCP"),
        "udp4" | "udp6" => Some("UDP"),
        _ => None,
    }
}

fn remote_is_local(label: &str) -> bool {
    label
        .split_once("<->")
        .and_then(|(_, remote)| crate::lan::parse_endpoint(remote))
        .is_some_and(crate::lan::is_local_address)
}

/// FR — Écarte le premier échantillon (cumuls depuis le début des connexions).
/// EN — Drops the first sample (cumulated since the connections started).
#[derive(Debug, Default)]
pub struct DeltaFilter {
    samples: u64,
}

impl DeltaFilter {
    /// FR — Retourne la ligne si elle porte un écart exploitable.
    /// EN — Returns the line when it carries a usable delta.
    pub fn accept(&mut self, line: NettopLine) -> Option<NettopLine> {
        match line {
            NettopLine::Header => {
                self.samples += 1;
                None
            }
            NettopLine::Ignored => None,
            data if self.samples >= 2 => Some(data),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_rows() {
        assert_eq!(parse_line("time,,bytes_in,bytes_out,\r"), NettopLine::Header);
        assert_eq!(
            parse_line("18:05:05.148403,apsd.365,4280,9267,"),
            NettopLine::Process { pid: 365, name: "apsd".into(), rx: 4280, tx: 9267 }
        );
        assert_eq!(
            parse_line("18:03:29.906221,tcp4 192.168.1.102:59305<->17.57.146.184:5223,4604,13389,"),
            NettopLine::Socket { proto: "TCP".into(), local: false, rx: 4604, tx: 13389 }
        );
        assert_eq!(
            parse_line("18:03:29.905936,udp6 *.5353<->*.*,0,154260,"),
            NettopLine::Socket { proto: "UDP".into(), local: false, rx: 0, tx: 154260 }
        );
    }

    #[test]
    fn handles_names_with_dots_and_empty_counts() {
        assert_eq!(
            parse_line("18:03:29.908602,2.1.316.46747,231084,819479,"),
            NettopLine::Process { pid: 46747, name: "2.1.316".into(), rx: 231084, tx: 819479 }
        );
        assert_eq!(
            parse_line("18:03:29.906409,tcp4 *:445<->*:*,,,"),
            NettopLine::Socket { proto: "TCP".into(), local: false, rx: 0, tx: 0 }
        );
        assert_eq!(parse_line("garbage"), NettopLine::Ignored);
    }

    #[test]
    fn marks_connections_to_the_local_network() {
        assert_eq!(
            parse_line("14:51:28.947438,tcp4 192.168.1.131:57313<->192.168.1.40:445,23732519,1170,"),
            NettopLine::Socket { proto: "TCP".into(), local: true, rx: 23732519, tx: 1170 }
        );
        assert_eq!(
            parse_line("14:51:28.947438,tcp6 fe80::1c2b%en0.53317<->fe80::8a2%en0.53317,10,20,"),
            NettopLine::Socket { proto: "TCP".into(), local: true, rx: 10, tx: 20 }
        );
        assert_eq!(
            parse_line("14:51:28.948846,tcp4 192.168.1.131:55044<->172.64.155.209:443,3119,3688,"),
            NettopLine::Socket { proto: "TCP".into(), local: false, rx: 3119, tx: 3688 }
        );
    }

    #[test]
    fn skips_the_cumulated_first_sample() {
        let mut filter = DeltaFilter::default();
        let row = NettopLine::Process { pid: 1, name: "a".into(), rx: 9, tx: 9 };
        assert!(filter.accept(row.clone()).is_none());
        assert!(filter.accept(NettopLine::Header).is_none());
        assert!(filter.accept(row.clone()).is_none());
        assert!(filter.accept(NettopLine::Header).is_none());
        assert_eq!(filter.accept(row.clone()), Some(row));
    }
}
