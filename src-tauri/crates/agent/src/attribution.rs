//! FR — Attribue chaque paquet au processus propriétaire de son port local. Les octets d'un
//!      port encore inconnu attendent brièvement que son socket apparaisse ; à défaut, ils
//!      vont au dernier processus ayant parlé au même serveur, sinon au trafic non identifié.
//! EN — Attributes each packet to the process owning its local port. Bytes of a port not yet
//!      known wait briefly for its socket to appear; failing that, they go to the last process
//!      that talked to the same server, otherwise to unidentified traffic.

use lanpulse_core::decode::{decode_ip, protocol_label, PROTO_TCP, PROTO_UDP};
use lanpulse_core::lan::is_local_address;
use lanpulse_core::protocol::UNATTRIBUTED_NAME;
use netstat2::{get_sockets_info, AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::usage::UsageCollector;

type PortKey = (u8, u16);
type Remote = (IpAddr, u16);

const KEEP: Duration = Duration::from_secs(30);
const LIMBO: Duration = Duration::from_secs(3);
const MIN_REFRESH: Duration = Duration::from_millis(100);
const PERIODIC_REFRESH: Duration = Duration::from_secs(2);

struct Pending {
    rx: u64,
    tx: u64,
    since: Instant,
    remote: Remote,
}

struct SocketRow {
    key: PortKey,
    remote: Option<Remote>,
    pid: u32,
}

fn socket_table() -> Vec<SocketRow> {
    let families = AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6;
    let protocols = ProtocolFlags::TCP | ProtocolFlags::UDP;
    let Ok(sockets) = get_sockets_info(families, protocols) else { return Vec::new() };
    let mut rows = Vec::with_capacity(sockets.len());
    for socket in sockets {
        let Some(pid) = socket.associated_pids.first().copied() else { continue };
        match socket.protocol_socket_info {
            ProtocolSocketInfo::Tcp(tcp) => {
                let remote = (tcp.remote_port != 0 && !tcp.remote_addr.is_unspecified())
                    .then_some((tcp.remote_addr, tcp.remote_port));
                rows.push(SocketRow { key: (PROTO_TCP, tcp.local_port), remote, pid });
            }
            ProtocolSocketInfo::Udp(udp) => {
                rows.push(SocketRow { key: (PROTO_UDP, udp.local_port), remote: None, pid });
            }
        }
    }
    rows
}

/// FR — Table port → processus maintenue à jour pendant la capture.
/// EN — Port → process table kept up to date during capture.
pub struct Attributor {
    collector: Arc<UsageCollector>,
    system: sysinfo::System,
    names: HashMap<u32, String>,
    sockets: HashMap<PortKey, (u32, Instant)>,
    remotes: HashMap<Remote, (u32, Instant)>,
    limbo: HashMap<PortKey, Pending>,
    last_merge: Instant,
}

impl Attributor {
    /// FR — Crée l'attributeur et lit une première fois la table des sockets.
    /// EN — Creates the attributor and reads the socket table a first time.
    pub fn new(collector: Arc<UsageCollector>) -> Self {
        let mut attributor = Self {
            collector,
            system: sysinfo::System::new(),
            names: HashMap::new(),
            sockets: HashMap::new(),
            remotes: HashMap::new(),
            limbo: HashMap::new(),
            last_merge: Instant::now(),
        };
        attributor.refresh_table();
        attributor
    }

    fn name_of(&self, pid: u32) -> &str {
        self.names.get(&pid).map_or(UNATTRIBUTED_NAME, String::as_str)
    }

    fn credit(&self, pid: u32, rx: u64, tx: u64, remote: IpAddr) {
        self.collector.add_process(pid, self.name_of(pid), rx, tx, is_local_address(remote));
    }

    fn refresh_table(&mut self) {
        let seen_at = Instant::now();
        let table = socket_table();
        let missing: Vec<sysinfo::Pid> = table
            .iter()
            .filter(|row| !self.names.contains_key(&row.pid))
            .map(|row| sysinfo::Pid::from_u32(row.pid))
            .collect();
        if !missing.is_empty() {
            self.system.refresh_processes(sysinfo::ProcessesToUpdate::Some(&missing), true);
            for pid in missing {
                if let Some(process) = self.system.process(pid) {
                    self.names.insert(pid.as_u32(), process.name().to_string_lossy().to_string());
                }
            }
        }
        for row in table {
            self.sockets.insert(row.key, (row.pid, seen_at));
            if let Some(remote) = row.remote {
                self.remotes.insert(remote, (row.pid, seen_at));
            }
        }
        self.sockets.retain(|_, (_, seen)| seen.elapsed() < KEEP);
        self.remotes.retain(|_, (_, seen)| seen.elapsed() < KEEP);
        if self.names.len() > 4000 {
            self.names.clear(); // les PID sont recyclés par le système
        }
        self.last_merge = seen_at;
    }

    fn merge(&mut self) {
        self.refresh_table();
        let limbo = std::mem::take(&mut self.limbo);
        for (key, pending) in limbo {
            if let Some((pid, _)) = self.sockets.get(&key).copied() {
                self.credit(pid, pending.rx, pending.tx, pending.remote.0);
            } else if pending.since.elapsed() > LIMBO {
                let pid = self.remotes.get(&pending.remote).map_or(0, |(pid, _)| *pid);
                self.credit(pid, pending.rx, pending.tx, pending.remote.0);
            } else {
                self.limbo.insert(key, pending);
            }
        }
    }

    /// FR — Comptabilise un paquet commençant à l'en-tête IP.
    /// EN — Accounts for a packet starting at the IP header.
    pub fn record_packet(&mut self, packet: &[u8], wire_len: u64, outgoing: bool) {
        if self.last_merge.elapsed() > PERIODIC_REFRESH {
            self.merge();
        }
        let Some(decoded) = decode_ip(packet) else { return };
        let (rx, tx) = if outgoing { (0, wire_len) } else { (wire_len, 0) };
        self.collector.add_protocol(protocol_label(decoded.proto), rx, tx);
        if decoded.proto != PROTO_TCP && decoded.proto != PROTO_UDP {
            let remote = if outgoing { decoded.dst } else { decoded.src };
            self.collector.add_process(0, UNATTRIBUTED_NAME, rx, tx, is_local_address(remote));
            return;
        }
        let (local_port, remote) = if outgoing {
            (decoded.src_port, (decoded.dst, decoded.dst_port))
        } else {
            (decoded.dst_port, (decoded.src, decoded.src_port))
        };
        let key = (decoded.proto, local_port);
        if !self.sockets.contains_key(&key) && self.last_merge.elapsed() > MIN_REFRESH {
            self.merge();
        }
        if let Some((pid, _)) = self.sockets.get(&key).copied() {
            self.credit(pid, rx, tx, remote.0);
            self.remotes.insert(remote, (pid, Instant::now()));
        } else {
            let pending = self
                .limbo
                .entry(key)
                .or_insert_with(|| Pending { rx: 0, tx: 0, since: Instant::now(), remote });
            pending.rx += rx;
            pending.tx += tx;
        }
    }
}
