//! FR — Ports locaux ouverts par des processus donnés. L'agent a les droits nécessaires pour
//!      les lire chez tous les comptes : l'application, elle, ne voit que ceux de l'utilisateur.
//! EN — Local ports opened by given processes. The agent has the rights needed to read them
//!      for every account: the application only sees those of the user.

use lanpulse_core::protocol::ProcessPorts;
use std::collections::{BTreeSet, HashMap};

/// FR — Ports de chaque processus demandé ; un processus terminé est absent du résultat.
/// EN — Ports of each requested process; a finished process is missing from the result.
#[cfg(target_os = "macos")]
pub fn process_ports(pids: &BTreeSet<u32>) -> HashMap<u32, ProcessPorts> {
    pids.iter().filter_map(|pid| Some((*pid, macos::ports_of(*pid)?))).collect()
}

/// FR — Ports de chaque processus demandé ; un processus terminé est absent du résultat.
/// EN — Ports of each requested process; a finished process is missing from the result.
#[cfg(not(target_os = "macos"))]
pub fn process_ports(pids: &BTreeSet<u32>) -> HashMap<u32, ProcessPorts> {
    use netstat2::{get_sockets_info, AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo};
    let mut ports: HashMap<u32, ProcessPorts> = HashMap::new();
    if pids.is_empty() {
        return ports;
    }
    let families = AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6;
    let Ok(sockets) = get_sockets_info(families, ProtocolFlags::TCP | ProtocolFlags::UDP) else { return ports };
    for socket in sockets {
        for pid in socket.associated_pids.iter().filter(|pid| pids.contains(pid)) {
            let found = ports.entry(*pid).or_default();
            match &socket.protocol_socket_info {
                ProtocolSocketInfo::Tcp(tcp) => found.tcp.insert(tcp.local_port),
                ProtocolSocketInfo::Udp(udp) => found.udp.insert(udp.local_port),
            };
        }
    }
    ports
}

#[cfg(target_os = "macos")]
mod macos {
    use super::ProcessPorts;
    use std::mem::size_of;

    const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
    /// FR — `struct socket_fdinfo` de `<sys/proc_info.h>` : taille et positions des champs lus.
    /// EN — `struct socket_fdinfo` of `<sys/proc_info.h>`: size and offsets of the fields read.
    const SOCKET_INFO_LEN: usize = 792;
    const KIND_OFFSET: usize = 256;
    const LOCAL_PORT_OFFSET: usize = 268;
    const SOCKINFO_IN: i32 = 1;
    const SOCKINFO_TCP: i32 = 2;

    #[repr(C, align(8))]
    struct SocketInfo([u8; SOCKET_INFO_LEN]);

    fn descriptors(pid: libc::c_int) -> Option<Vec<libc::proc_fdinfo>> {
        // SAFETY: un tampon nul demande seulement la taille nécessaire.
        let needed = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return None;
        }
        // Marge pour les descripteurs ouverts entre les deux appels.
        let capacity = needed as usize / size_of::<libc::proc_fdinfo>() + 32;
        let mut list: Vec<libc::proc_fdinfo> = Vec::with_capacity(capacity);
        let bytes = (capacity * size_of::<libc::proc_fdinfo>()) as libc::c_int;
        // SAFETY: `list` peut recevoir `bytes` octets ; le noyau retourne le nombre d'octets écrits.
        let written = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, list.as_mut_ptr().cast(), bytes) };
        if written <= 0 {
            return None;
        }
        // SAFETY: le noyau a initialisé ces éléments, dans la limite de la capacité.
        unsafe { list.set_len((written as usize / size_of::<libc::proc_fdinfo>()).min(capacity)) };
        Some(list)
    }

    /// FR — Ports d'un processus, ou `None` s'il est terminé ou illisible.
    /// EN — Ports of one process, or `None` when it ended or cannot be read.
    pub fn ports_of(pid: u32) -> Option<ProcessPorts> {
        let pid = libc::c_int::try_from(pid).ok()?;
        let mut ports = ProcessPorts::default();
        for descriptor in descriptors(pid)?.iter().filter(|d| d.proc_fdtype == libc::PROX_FDTYPE_SOCKET as u32) {
            let mut info = SocketInfo([0; SOCKET_INFO_LEN]);
            // SAFETY: `info` fait exactement la taille annoncée et n'est lu qu'après un retour complet.
            let read = unsafe {
                libc::proc_pidfdinfo(pid, descriptor.proc_fd, PROC_PIDFDSOCKETINFO, info.0.as_mut_ptr().cast(), SOCKET_INFO_LEN as libc::c_int)
            };
            if read != SOCKET_INFO_LEN as libc::c_int {
                continue;
            }
            let field = |offset: usize| [info.0[offset], info.0[offset + 1], info.0[offset + 2], info.0[offset + 3]];
            // Le port est rangé en ordre réseau dans les deux premiers octets d'un entier.
            let port = u16::from_be_bytes([info.0[LOCAL_PORT_OFFSET], info.0[LOCAL_PORT_OFFSET + 1]]);
            if port == 0 {
                continue;
            }
            match i32::from_ne_bytes(field(KIND_OFFSET)) {
                SOCKINFO_TCP => ports.tcp.insert(port),
                SOCKINFO_IN => ports.udp.insert(port),
                _ => continue,
            };
        }
        Some(ports)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, UdpSocket};

    #[test]
    fn finds_the_ports_of_a_process_and_ignores_the_others() {
        let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
        let udp = UdpSocket::bind("[::1]:0").unwrap();
        let own = std::process::id();
        let found = process_ports(&BTreeSet::from([own]));
        assert!(found[&own].tcp.contains(&tcp.local_addr().unwrap().port()));
        assert!(found[&own].udp.contains(&udp.local_addr().unwrap().port()));
        assert!(process_ports(&BTreeSet::new()).is_empty());
    }
}
