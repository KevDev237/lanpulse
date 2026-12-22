//! FR — Linux : mesure par socket brut (aucune bibliothèque requise) et limitation par nftables.
//! EN — Linux: measuring through a raw socket (no library needed) and limiting through nftables.

use lanpulse_core::firewall::{nft_script, NFT_TABLE};
use lanpulse_core::protocol::EnforcementPlan;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::attribution::Attributor;
use crate::usage::UsageCollector;

const NFT_CANDIDATES: [&str; 3] = ["/usr/sbin/nft", "/sbin/nft", "/usr/bin/nft"];
const SNAP_LEN: usize = 128;
const PACKET_OUTGOING: u8 = 4;
const PACKET_HOST: u8 = 0;

fn nft_binary() -> Option<&'static str> {
    NFT_CANDIDATES.into_iter().find(|path| Path::new(path).exists())
}

/// FR — Applique les plans avec nftables.
/// EN — Enforces plans with nftables.
#[derive(Default)]
pub struct Enforcer {
    active: bool,
}

impl Enforcer {
    /// FR — Crée l'exécutant, sans rien modifier.
    /// EN — Creates the enforcer without changing anything.
    pub fn new() -> Self {
        Self { active: true }
    }

    /// FR — Remplace atomiquement la table LanPulse.
    /// EN — Atomically replaces the LanPulse table.
    pub fn apply(&mut self, plan: &EnforcementPlan) -> Result<(), String> {
        if plan.rules.iter().all(|rule| rule.is_idle()) {
            self.clear();
            return Ok(());
        }
        let binary = nft_binary().ok_or("nftables n'est pas installé")?;
        let mut child = Command::new(binary)
            .args(["-f", "-"])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(nft_script(plan).as_bytes()).map_err(|e| e.to_string())?;
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        self.active = true;
        Ok(())
    }

    /// FR — Retire la table LanPulse.
    /// EN — Removes the LanPulse table.
    pub fn clear(&mut self) {
        if !std::mem::take(&mut self.active) {
            return;
        }
        if let Some(binary) = nft_binary() {
            let _ = Command::new(binary)
                .args(["delete", "table", "inet", NFT_TABLE])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

/// FR — Index de l'interface de la route par défaut : les ponts Docker ou VM compteraient sinon deux fois.
/// EN — Index of the default route interface: Docker or VM bridges would otherwise count twice.
fn default_interface_index() -> Option<u32> {
    let routes = std::fs::read_to_string("/proc/net/route").ok()?;
    let name = routes.lines().skip(1).find_map(|line| {
        let mut columns = line.split_whitespace();
        let interface = columns.next()?;
        (columns.next()? == "00000000").then(|| interface.to_string())
    })?;
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: `name` est une chaîne C valide pendant tout l'appel.
    let index = unsafe { libc::if_nametoindex(name.as_ptr()) };
    (index != 0).then_some(index)
}

fn capture_loop(usage: &Arc<UsageCollector>) -> Result<(), String> {
    // SOCK_DGRAM retire l'en-tête de lien : le paquet commence à l'en-tête IP sur tout type d'interface.
    let protocol = (libc::ETH_P_ALL as u16).to_be() as libc::c_int;
    // SAFETY: appel sans pointeur ; le descripteur retourné est vérifié avant usage.
    let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_DGRAM, protocol) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let timeout = libc::timeval { tv_sec: 1, tv_usec: 0 };
    // SAFETY: `timeout` vit pendant l'appel et sa taille est celle attendue par SO_RCVTIMEO.
    unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &timeout as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    usage.set_capture(true, "Capture active");
    let mut attributor = Attributor::new(Arc::clone(usage));
    let mut interface = default_interface_index();
    let mut checked_at = Instant::now();
    let mut buffer = [0u8; SNAP_LEN];
    loop {
        if checked_at.elapsed() > Duration::from_secs(5) {
            interface = default_interface_index();
            checked_at = Instant::now();
        }
        let mut address: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
        let mut address_len = std::mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t;
        // SAFETY: le tampon et l'adresse sont valides pour les tailles transmises ; MSG_TRUNC rend la taille réelle.
        let received = unsafe {
            libc::recvfrom(
                fd,
                buffer.as_mut_ptr() as *mut libc::c_void,
                buffer.len(),
                libc::MSG_TRUNC,
                &mut address as *mut _ as *mut libc::sockaddr,
                &mut address_len,
            )
        };
        if received < 0 {
            let error = std::io::Error::last_os_error();
            match error.kind() {
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::Interrupted => continue,
                _ => {
                    // SAFETY: `fd` est ouvert et n'est plus utilisé après cette fermeture.
                    unsafe { libc::close(fd) };
                    return Err(error.to_string());
                }
            }
        }
        if interface.is_some_and(|index| index as i32 != address.sll_ifindex) {
            continue;
        }
        let outgoing = match address.sll_pkttype {
            PACKET_OUTGOING => true,
            PACKET_HOST => false,
            _ => continue,
        };
        let captured = (received as usize).min(buffer.len());
        attributor.record_packet(&buffer[..captured], received as u64, outgoing);
    }
}

/// FR — Lance la capture ; une erreur est signalée à l'application et retentée.
/// EN — Starts the capture; an error is reported to the application and retried.
pub fn spawn_capture(usage: Arc<UsageCollector>) {
    std::thread::spawn(move || loop {
        if let Err(message) = capture_loop(&usage) {
            usage.set_capture(false, format!("Capture impossible : {message}"));
        }
        std::thread::sleep(Duration::from_secs(5));
    });
}
