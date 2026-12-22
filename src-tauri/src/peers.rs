//! Découverte et partage entre machines du même réseau local.
//!
//! FR — Le partage reste silencieux tant qu'aucune autre machine LanPulse ne répond. À la
//!      connexion à un réseau, ou à l'activation du partage, la machine envoie un message de
//!      présence (`Hello`), deux fois à 3 minutes d'écart. Une machine qui partage répond
//!      (`Reply`) ; dès lors, et seulement alors, les deux s'annoncent toutes les 5 secondes.
//!      Sans nouvelles des autres pendant 30 secondes, la machine se tait et renvoie ses deux
//!      messages de présence. Partage désactivé : rien n'est envoyé.
//!      LanPulse écoute sur trois ports : si un autre logiciel en occupe un, les deux autres
//!      suffisent. Chaque message part vers les trois.
//! EN — Sharing stays silent as long as no other LanPulse machine answers. On joining a network,
//!      or when sharing is enabled, the machine sends a presence message (`Hello`), twice, 3
//!      minutes apart. A sharing machine answers (`Reply`); from then on, and only then, both
//!      announce themselves every 5 seconds. Without news from the others for 30 seconds, the
//!      machine goes quiet and sends its two presence messages again. Sharing disabled:
//!      nothing is sent.
//!      LanPulse listens on three ports: when another program holds one, the other two are
//!      enough. Each message goes to all three.

use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};

use crate::db::PeriodTotals;

/// FR — Ports d'écoute ; le premier est celui des versions précédentes.
/// EN — Listening ports; the first one is that of earlier versions.
pub const PORTS: [u16; 3] = [47321, 47322, 47323];
/// FR — Messages de présence envoyés sans réponse, et leur écart.
/// EN — Presence messages sent without an answer, and their spacing.
pub const HELLO_COUNT: u8 = 2;
pub const HELLO_INTERVAL_SECS: i64 = 180;
/// FR — Sans message des autres pendant ce délai, le partage se tait.
/// EN — Without any message from the others for this long, sharing goes quiet.
pub const PEER_SILENCE_SECS: i64 = 30;
pub const APP_TAG: &str = "lanpulse";
/// Un pair est considéré en ligne s'il s'est annoncé dans ce délai.
pub const ONLINE_SECS: i64 = 15;

/// FR — Nature d'un message. Les versions précédentes n'envoient que des annonces, et lisent
///      les deux autres comme des annonces.
/// EN — Kind of a message. Earlier versions only send announcements, and read the two others
///      as announcements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageKind {
    #[default]
    Announce,
    Hello,
    Reply,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Announce {
    pub app: String,
    pub v: u8,
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub network_id: String,
    pub network_name: String,
    /// Débit instantané en octets/s.
    pub rate_rx: f64,
    pub rate_tx: f64,
    pub totals: PeriodTotals,
    pub ts: i64,
    /// FR — Vrai quand la machine arrête le partage : les autres l'oublient aussitôt.
    ///      Absent des annonces des versions précédentes, d'où la valeur par défaut.
    /// EN — True when the machine stops sharing: the others forget it at once.
    ///      Missing from announcements of earlier versions, hence the default value.
    #[serde(default)]
    pub withdrawn: bool,
    #[serde(default)]
    pub kind: MessageKind,
}

/// FR — État de la découverte sur le réseau courant.
/// EN — Discovery state on the current network.
#[derive(Debug, Default)]
pub struct Discovery {
    hellos_sent: u8,
    next_hello: i64,
    last_heard: i64,
    was_active: bool,
}

impl Discovery {
    /// FR — Repart de zéro : nouveau réseau, partage activé ou sortie de veille.
    /// EN — Starts over: new network, sharing enabled or waking from sleep.
    pub fn restart(&mut self, now: i64) {
        *self = Self { next_hello: now, ..Self::default() };
    }

    /// FR — Note qu'une autre machine LanPulse vient de se manifester.
    /// EN — Records that another LanPulse machine just showed up.
    pub fn heard(&mut self, now: i64) {
        self.last_heard = now;
    }

    /// FR — Vrai si une autre machine s'est manifestée récemment : le partage est actif.
    /// EN — True when another machine showed up recently: sharing is active.
    pub fn is_active(&self, now: i64) -> bool {
        self.last_heard > 0 && now - self.last_heard <= PEER_SILENCE_SECS
    }

    /// FR — Message à envoyer maintenant, s'il y en a un.
    /// EN — Message to send now, if any.
    pub fn next_message(&mut self, now: i64) -> Option<MessageKind> {
        let active = self.is_active(now);
        if self.was_active && !active {
            self.restart(now);
        }
        self.was_active = active;
        if active {
            return Some(MessageKind::Announce);
        }
        if self.hellos_sent < HELLO_COUNT && now >= self.next_hello {
            self.hellos_sent += 1;
            self.next_hello = now + HELLO_INTERVAL_SECS;
            return Some(MessageKind::Hello);
        }
        None
    }
}

/// FR — Ouvre un port partageable : un autre logiciel peut l'écouter en même temps. Lecture
///      bloquante, sans délai : le fil d'écoute dort tant que rien n'arrive.
/// EN — Opens a shareable port: another program can listen to it at the same time. Blocking
///      reads, without timeout: the listening thread sleeps until something arrives.
fn bind_port(port: u16) -> std::io::Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(all(unix, not(any(target_os = "solaris", target_os = "illumos"))))]
    s.set_reuse_port(true)?;
    s.set_broadcast(true)?;
    s.bind(&SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port)).into())?;
    Ok(s.into())
}

/// FR — Ouvre tous les ports disponibles parmi `PORTS`.
/// EN — Opens every available port among `PORTS`.
pub fn bind_all() -> Vec<UdpSocket> {
    PORTS
        .iter()
        .filter_map(|port| match bind_port(*port) {
            Ok(socket) => Some(socket),
            Err(e) => {
                eprintln!("[lanpulse] port {port} indisponible : {e}");
                None
            }
        })
        .collect()
}

/// FR — Diffuse un message vers les trois ports, en broadcast global et sur l'adresse de
///      diffusion du sous-réseau (certains systèmes ignorent 255.255.255.255).
/// EN — Broadcasts a message to the three ports, globally and on the subnet broadcast address
///      (some systems ignore 255.255.255.255).
pub fn send(sock: &UdpSocket, a: &Announce, subnet_broadcast: Option<&str>) {
    let Ok(payload) = serde_json::to_vec(a) else { return };
    let subnet = subnet_broadcast.and_then(|s| s.parse::<Ipv4Addr>().ok()).filter(|b| *b != Ipv4Addr::BROADCAST);
    for port in PORTS {
        let _ = sock.send_to(&payload, (Ipv4Addr::BROADCAST, port));
        if let Some(b) = subnet {
            let _ = sock.send_to(&payload, (b, port));
        }
    }
}

/// FR — Répond directement à la machine qui a signalé sa présence, sur le port d'où elle écrit.
/// EN — Answers the machine that reported its presence directly, on the port it writes from.
pub fn reply(sock: &UdpSocket, a: &Announce, to: SocketAddr) {
    if let Ok(payload) = serde_json::to_vec(a) {
        let _ = sock.send_to(&payload, to);
    }
}

pub fn parse(buf: &[u8]) -> Option<Announce> {
    let a: Announce = serde_json::from_slice(buf).ok()?;
    if a.app != APP_TAG || a.device_id.is_empty() || a.device_name.len() > 128 {
        return None;
    }
    Some(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earlier_announcements_are_not_withdrawals() {
        let payload = r#"{"app":"lanpulse","v":1,"device_id":"a","device_name":"PC","os":"macOS",
            "network_id":"n","network_name":"N","rate_rx":0.0,"rate_tx":0.0,
            "totals":{"session":{"rx":0,"tx":0,"since":0,"until":null},"day":{"rx":0,"tx":0},
            "week":{"rx":0,"tx":0},"month":{"rx":0,"tx":0}},"ts":0}"#;
        let announce = parse(payload.as_bytes()).unwrap();
        assert!(!announce.withdrawn);
        assert_eq!(announce.kind, MessageKind::Announce);
    }

    #[test]
    fn silent_until_someone_answers_then_quiet_again() {
        let mut discovery = Discovery::default();
        discovery.restart(1000);
        // Deux messages de présence à 3 minutes d'écart, puis plus rien.
        let sent: Vec<(i64, MessageKind)> = (1000..1600)
            .step_by(5)
            .filter_map(|now| discovery.next_message(now).map(|kind| (now, kind)))
            .collect();
        assert_eq!(sent, vec![(1000, MessageKind::Hello), (1180, MessageKind::Hello)]);
        assert!(!discovery.is_active(1600));

        // Une réponse arrive : annonces régulières tant que l'autre machine se manifeste.
        discovery.heard(1600);
        assert_eq!(discovery.next_message(1605), Some(MessageKind::Announce));
        discovery.heard(1620);
        assert_eq!(discovery.next_message(1645), Some(MessageKind::Announce));
        // Silence de l'autre : la machine se tait et renvoie ses messages de présence.
        assert_eq!(discovery.next_message(1655), Some(MessageKind::Hello));
        assert_eq!(discovery.next_message(1660), None);
    }

    #[test]
    fn withdrawal_survives_a_round_trip() {
        let announce = Announce {
            app: APP_TAG.into(),
            v: 1,
            device_id: "a".into(),
            device_name: "PC".into(),
            os: "macOS".into(),
            network_id: "n".into(),
            network_name: "N".into(),
            rate_rx: 0.0,
            rate_tx: 0.0,
            totals: PeriodTotals::default(),
            ts: 0,
            withdrawn: true,
            kind: MessageKind::Reply,
        };
        let parsed = parse(&serde_json::to_vec(&announce).unwrap()).unwrap();
        assert!(parsed.withdrawn);
        assert_eq!(parsed.kind, MessageKind::Reply);
        assert!(String::from_utf8(serde_json::to_vec(&announce).unwrap()).unwrap().contains(r#""kind":"reply""#));
    }
}
