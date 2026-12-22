//! FR — Accès à WinDivert, chargé au démarrage depuis le dossier de l'agent. Le pilote
//!      officiel signé est fourni à côté de l'exécutable.
//! EN — Access to WinDivert, loaded at startup from the agent folder. The official
//!      signed driver sits next to the executable.

use std::ffi::{c_char, c_void, CString};
use std::os::windows::ffi::OsStrExt;
use std::sync::{Arc, OnceLock};
use windows_sys::core::BOOL;
use windows_sys::Win32::Foundation::{HANDLE, HMODULE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_WITH_ALTERED_SEARCH_PATH};

const LAYER_NETWORK: i32 = 0;
const FLAG_SNIFF: u64 = 0x0001;
const FLAG_RECV_ONLY: u64 = 0x0004;
const SHUTDOWN_BOTH: i32 = 3;
const OUTBOUND_BIT: u32 = 1 << 17;

/// FR — Métadonnées d'un paquet (`WINDIVERT_ADDRESS`, 80 octets) ; à renvoyer telles quelles.
/// EN — Packet metadata (`WINDIVERT_ADDRESS`, 80 bytes); to be sent back unchanged.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct PacketAddress {
    timestamp: i64,
    flags: u32,
    reserved: u32,
    data: [u8; 64],
}

impl PacketAddress {
    fn zeroed() -> Self {
        Self { timestamp: 0, flags: 0, reserved: 0, data: [0; 64] }
    }

    /// FR — Vrai pour un paquet sortant.
    /// EN — True for an outgoing packet.
    pub fn outbound(&self) -> bool {
        self.flags & OUTBOUND_BIT != 0
    }
}

type OpenFn = unsafe extern "C" fn(*const c_char, i32, i16, u64) -> HANDLE;
type RecvFn = unsafe extern "C" fn(HANDLE, *mut c_void, u32, *mut u32, *mut PacketAddress) -> BOOL;
type SendFn = unsafe extern "C" fn(HANDLE, *const c_void, u32, *mut u32, *const PacketAddress) -> BOOL;
type ShutdownFn = unsafe extern "C" fn(HANDLE, i32) -> BOOL;
type CloseFn = unsafe extern "C" fn(HANDLE) -> BOOL;

struct Library {
    open: OpenFn,
    recv: RecvFn,
    send: SendFn,
    shutdown: ShutdownFn,
    close: CloseFn,
}

fn symbol(module: HMODULE, name: &[u8]) -> Result<*const c_void, String> {
    // SAFETY: `module` est chargé et `name` se termine par un zéro.
    let address = unsafe { GetProcAddress(module, name.as_ptr()) };
    address.map(|f| f as *const c_void).ok_or_else(|| "symbole WinDivert absent".to_string())
}

fn load_library() -> Result<Library, String> {
    let path = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("WinDivert.dll");
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: le chemin est terminé par zéro et reste valide pendant l'appel.
    let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_WITH_ALTERED_SEARCH_PATH) };
    if module.is_null() {
        return Err(format!("WinDivert.dll introuvable : {}", std::io::Error::last_os_error()));
    }
    // SAFETY: chaque symbole correspond à la signature C publiée dans windivert.h.
    unsafe {
        Ok(Library {
            open: std::mem::transmute::<*const c_void, OpenFn>(symbol(module, b"WinDivertOpen\0")?),
            recv: std::mem::transmute::<*const c_void, RecvFn>(symbol(module, b"WinDivertRecv\0")?),
            send: std::mem::transmute::<*const c_void, SendFn>(symbol(module, b"WinDivertSend\0")?),
            shutdown: std::mem::transmute::<*const c_void, ShutdownFn>(symbol(module, b"WinDivertShutdown\0")?),
            close: std::mem::transmute::<*const c_void, CloseFn>(symbol(module, b"WinDivertClose\0")?),
        })
    }
}

fn library() -> Result<&'static Library, String> {
    static LIBRARY: OnceLock<Result<Library, String>> = OnceLock::new();
    LIBRARY.get_or_init(load_library).as_ref().map_err(Clone::clone)
}

/// FR — Poignée WinDivert, fermée à sa destruction.
/// EN — WinDivert handle, closed when dropped.
pub struct Divert {
    handle: HANDLE,
    library: &'static Library,
}

// SAFETY: WinDivert autorise les appels concurrents sur une même poignée.
unsafe impl Send for Divert {}
unsafe impl Sync for Divert {}

impl Divert {
    fn open(filter: &str, priority: i16, flags: u64) -> Result<Arc<Self>, String> {
        let library = library()?;
        let filter = CString::new(filter).map_err(|e| e.to_string())?;
        // SAFETY: le filtre est une chaîne C valide pendant l'appel.
        let handle = unsafe { (library.open)(filter.as_ptr(), LAYER_NETWORK, priority, flags) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(format!("WinDivert : {}", std::io::Error::last_os_error()));
        }
        Ok(Arc::new(Self { handle, library }))
    }

    /// FR — Observe le trafic sans le retenir.
    /// EN — Observes traffic without holding it.
    pub fn open_sniffer() -> Result<Arc<Self>, String> {
        Self::open("!loopback and (ip or ipv6)", 0, FLAG_SNIFF | FLAG_RECV_ONLY)
    }

    /// FR — Retient le trafic TCP/UDP, à relayer par l'agent. Si l'agent s'arrête, le trafic reprend seul.
    /// EN — Holds TCP/UDP traffic, to be relayed by the agent. If the agent stops, traffic resumes by itself.
    pub fn open_shaper() -> Result<Arc<Self>, String> {
        Self::open("!loopback and (tcp or udp)", 1000, 0)
    }

    /// FR — Reçoit un paquet ; `None` quand la poignée a été arrêtée.
    /// EN — Receives a packet; `None` once the handle has been shut down.
    pub fn recv(&self, buffer: &mut [u8]) -> Option<(usize, PacketAddress)> {
        let mut received = 0u32;
        let mut address = PacketAddress::zeroed();
        // SAFETY: le tampon, sa taille et les pointeurs de sortie sont valides pendant l'appel.
        let ok = unsafe {
            (self.library.recv)(self.handle, buffer.as_mut_ptr() as *mut c_void, buffer.len() as u32, &mut received, &mut address)
        };
        (ok != 0).then_some((received as usize, address))
    }

    /// FR — Réinjecte un paquet retenu.
    /// EN — Reinjects a held packet.
    pub fn send(&self, packet: &[u8], address: &PacketAddress) {
        let mut sent = 0u32;
        // SAFETY: le paquet et l'adresse sont valides pendant l'appel.
        unsafe {
            (self.library.send)(self.handle, packet.as_ptr() as *const c_void, packet.len() as u32, &mut sent, address);
        }
    }

    /// FR — Débloque les lectures en cours.
    /// EN — Unblocks pending reads.
    pub fn shutdown(&self) {
        // SAFETY: la poignée reste ouverte jusqu'à sa destruction.
        unsafe {
            (self.library.shutdown)(self.handle, SHUTDOWN_BOTH);
        }
    }
}

impl Drop for Divert {
    fn drop(&mut self) {
        // SAFETY: seule cette destruction ferme la poignée.
        unsafe {
            (self.library.close)(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_layout_matches_windivert() {
        assert_eq!(std::mem::size_of::<PacketAddress>(), 80);
    }
}
