//! FR — Windows : mesure et limitation par WinDivert, service système, tube nommé protégé.
//! EN — Windows: measuring and limiting through WinDivert, system service, protected named pipe.

use lanpulse_core::decode::{decode_ip, PROTO_TCP, PROTO_UDP};
use lanpulse_core::pacing::Pacer;
use lanpulse_core::protocol::{EnforcementPlan, WINDOWS_PIPE_NAME};
use std::cmp::Ordering as CmpOrdering;
use std::collections::{BinaryHeap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};
use windows_service::service::{
    ServiceAccess, ServiceControl, ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceInfo, ServiceStartType,
    ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};

use crate::attribution::Attributor;
use crate::server::AgentCore;
use crate::usage::UsageCollector;
use crate::windivert::{Divert, PacketAddress};

const SERVICE_NAME: &str = "LanPulseAgent";
const SERVICE_LABEL: &str = "LanPulse Agent";
const INSTALL_FOLDER: &str = "LanPulse Agent";
const PAYLOAD_FILES: [&str; 2] = ["WinDivert.dll", "WinDivert64.sys"];
/// FR — Système et administrateurs : tout ; utilisateurs de la session interactive : lecture et écriture.
/// EN — System and administrators: everything; interactive session users: read and write.
const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;IU)";
const PACKET_BUFFER: usize = 65535;

struct RateState {
    rule_id: u32,
    blocked: bool,
    down: Option<Pacer>,
    up: Option<Pacer>,
}

#[derive(Default)]
struct RateTable {
    rules: Vec<Mutex<RateState>>,
    ports: HashMap<(u8, u16), usize>,
}

/// FR — Garde l'horloge d'un débit inchangé : repartir de zéro à chaque nouveau port
///      oublierait l'attente en cours et ferait dépasser la limite.
/// EN — Keeps the clock of an unchanged rate: starting over at each new port would forget
///      the current wait and exceed the limit.
fn continued_pacer(rate: Option<u64>, previous: Option<Pacer>) -> Option<Pacer> {
    let rate = rate?;
    Some(previous.filter(|pacer| pacer.paces(rate)).unwrap_or_else(|| Pacer::new(rate)))
}

impl RateTable {
    fn pacers_of(&self, rule_id: u32) -> (Option<Pacer>, Option<Pacer>) {
        self.rules
            .iter()
            .map(|rule| rule.lock().unwrap())
            .find(|rule| rule.rule_id == rule_id)
            .map_or((None, None), |rule| (rule.down, rule.up))
    }

    fn from_plan(plan: &EnforcementPlan, previous: &RateTable) -> Self {
        let mut table = Self::default();
        for rule in plan.rules.iter().filter(|rule| !rule.is_idle()) {
            let index = table.rules.len();
            let (down, up) = previous.pacers_of(rule.id);
            table.rules.push(Mutex::new(RateState {
                rule_id: rule.id,
                blocked: rule.blocked,
                down: continued_pacer(rule.down_bytes_per_sec, down),
                up: continued_pacer(rule.up_bytes_per_sec, up),
            }));
            table.ports.extend(rule.tcp_ports.iter().map(|port| ((PROTO_TCP, *port), index)));
            table.ports.extend(rule.udp_ports.iter().map(|port| ((PROTO_UDP, *port), index)));
        }
        table
    }
}

struct HeldPacket {
    due: Instant,
    bytes: Vec<u8>,
    address: PacketAddress,
}

impl PartialEq for HeldPacket {
    fn eq(&self, other: &Self) -> bool {
        self.due == other.due
    }
}
impl Eq for HeldPacket {}
impl PartialOrd for HeldPacket {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeldPacket {
    // Inversé : le tas sort d'abord le paquet dont l'échéance est la plus proche.
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other.due.cmp(&self.due)
    }
}

#[derive(Default)]
struct HeldQueue {
    packets: Mutex<BinaryHeap<HeldPacket>>,
    ready: Condvar,
    closed: AtomicBool,
}

fn relay_loop(divert: Arc<Divert>, table: Arc<RwLock<RateTable>>, held: Arc<HeldQueue>) {
    let clock = Instant::now();
    let mut buffer = vec![0u8; PACKET_BUFFER];
    while let Some((len, address)) = divert.recv(&mut buffer) {
        let packet = &buffer[..len];
        let Some(decoded) = decode_ip(packet) else {
            divert.send(packet, &address);
            continue;
        };
        let outbound = address.outbound();
        let local_port = if outbound { decoded.src_port } else { decoded.dst_port };
        let delay = {
            let table = table.read().unwrap();
            table.ports.get(&(decoded.proto, local_port)).map(|index| {
                let mut state = table.rules[*index].lock().unwrap();
                if state.blocked {
                    return None;
                }
                let pacer = if outbound { state.up.as_mut() } else { state.down.as_mut() };
                match pacer {
                    Some(pacer) => pacer.schedule(clock.elapsed().as_secs_f64(), len),
                    None => Some(0.0),
                }
            })
        };
        match delay {
            None | Some(Some(0.0)) => divert.send(packet, &address),
            Some(None) => {} // bloqué, ou file pleine : TCP ralentira de lui-même
            Some(Some(seconds)) => {
                let due = Instant::now() + Duration::from_secs_f64(seconds);
                held.packets.lock().unwrap().push(HeldPacket { due, bytes: packet.to_vec(), address });
                held.ready.notify_one();
            }
        }
    }
}

fn release_loop(divert: Arc<Divert>, held: Arc<HeldQueue>) {
    let mut packets = held.packets.lock().unwrap();
    while !held.closed.load(Ordering::SeqCst) {
        let wait = match packets.peek() {
            None => Duration::from_millis(200),
            Some(next) if next.due > Instant::now() => next.due - Instant::now(),
            Some(_) => {
                if let Some(next) = packets.pop() {
                    drop(packets);
                    divert.send(&next.bytes, &next.address);
                    packets = held.packets.lock().unwrap();
                }
                continue;
            }
        };
        packets = held.ready.wait_timeout(packets, wait).unwrap().0;
    }
}

struct Shaper {
    divert: Arc<Divert>,
    table: Arc<RwLock<RateTable>>,
    held: Arc<HeldQueue>,
}

impl Shaper {
    fn start(table: RateTable) -> Result<Self, String> {
        let divert = Divert::open_shaper()?;
        let table = Arc::new(RwLock::new(table));
        let held = Arc::new(HeldQueue::default());
        let (relay_divert, relay_table, relay_held) = (Arc::clone(&divert), Arc::clone(&table), Arc::clone(&held));
        std::thread::spawn(move || relay_loop(relay_divert, relay_table, relay_held));
        let (release_divert, release_held) = (Arc::clone(&divert), Arc::clone(&held));
        std::thread::spawn(move || release_loop(release_divert, release_held));
        Ok(Self { divert, table, held })
    }

    fn stop(self) {
        self.held.closed.store(true, Ordering::SeqCst);
        self.held.ready.notify_all();
        self.divert.shutdown();
    }
}

/// FR — Applique les plans en relayant les paquets : aucun trafic n'est retenu sans limite active.
/// EN — Enforces plans by relaying packets: no traffic is held without an active limit.
#[derive(Default)]
pub struct Enforcer {
    shaper: Option<Shaper>,
}

impl Enforcer {
    /// FR — Crée l'exécutant, sans rien modifier.
    /// EN — Creates the enforcer without changing anything.
    pub fn new() -> Self {
        Self::default()
    }

    /// FR — Remplace les limites actives par celles du plan.
    /// EN — Replaces the active limits with those of the plan.
    pub fn apply(&mut self, plan: &EnforcementPlan) -> Result<(), String> {
        if plan.rules.iter().all(|rule| rule.is_idle()) {
            self.clear();
            return Ok(());
        }
        match &self.shaper {
            Some(shaper) => {
                let mut current = shaper.table.write().unwrap();
                let next = RateTable::from_plan(plan, &current);
                *current = next;
            }
            None => self.shaper = Some(Shaper::start(RateTable::from_plan(plan, &RateTable::default()))?),
        }
        Ok(())
    }

    /// FR — Rend la main au réseau : le trafic n'est plus relayé.
    /// EN — Hands the network back: traffic is no longer relayed.
    pub fn clear(&mut self) {
        if let Some(shaper) = self.shaper.take() {
            shaper.stop();
        }
    }
}

fn capture_loop(usage: &Arc<UsageCollector>) -> Result<(), String> {
    let sniffer = Divert::open_sniffer()?;
    usage.set_capture(true, "Capture active");
    let mut attributor = Attributor::new(Arc::clone(usage));
    let mut buffer = vec![0u8; PACKET_BUFFER];
    while let Some((len, address)) = sniffer.recv(&mut buffer) {
        attributor.record_packet(&buffer[..len], len as u64, address.outbound());
    }
    Err("capture interrompue".into())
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

fn wide(text: &str) -> Vec<u16> {
    OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect()
}

fn pipe_security() -> Result<SECURITY_ATTRIBUTES, String> {
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: la chaîne SDDL est constante ; le descripteur alloué vit jusqu'à la fin du service.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(PIPE_SDDL).as_ptr(), 1, &mut descriptor, std::ptr::null_mut())
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    })
}

fn serve_pipe(core: Arc<AgentCore>) -> Result<(), String> {
    let security = pipe_security()?;
    let name = wide(WINDOWS_PIPE_NAME);
    loop {
        // SAFETY: nom et attributs de sécurité restent valides ; la première instance empêche l'usurpation du nom.
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                &security,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // SAFETY: la poignée vient d'être créée ; aucune structure OVERLAPPED n'est utilisée.
        let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) } != 0
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        // SAFETY: `File` devient l'unique propriétaire de la poignée et la fermera.
        let pipe = unsafe { File::from_raw_handle(handle) };
        if connected {
            if let Ok(writer) = pipe.try_clone() {
                core.serve_connection(pipe, writer);
            }
        }
    }
}

fn start_agent() -> Arc<AgentCore> {
    let usage = Arc::new(UsageCollector::default());
    let core = AgentCore::new(Arc::clone(&usage));
    spawn_capture(usage);
    core.spawn_watchdog();
    core.spawn_port_watch();
    core
}

/// FR — Exécute l'agent dans la console, pour le diagnostic.
/// EN — Runs the agent in the console, for diagnostics.
pub fn run_console() -> Result<(), String> {
    serve_pipe(start_agent())
}

windows_service::define_windows_service!(ffi_service_main, service_main);

fn service_main(_arguments: Vec<OsString>) {
    let (stop_sender, stop_receiver) = mpsc::channel();
    let handler = move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            let _ = stop_sender.send(());
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(status) = service_control_handler::register(SERVICE_NAME, handler) else { return };
    let report = |state, accepted| {
        let _ = status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accepted,
            exit_code: ServiceExitCode::Win32(0),
            checkpoint: 0,
            wait_hint: Duration::default(),
            process_id: None,
        });
    };
    report(ServiceState::Running, ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN);
    let core = start_agent();
    let server_core = Arc::clone(&core);
    std::thread::spawn(move || serve_pipe(server_core));
    let _ = stop_receiver.recv();
    core.clear();
    report(ServiceState::Stopped, ServiceControlAccept::empty());
}

/// FR — Point d'entrée lancé par le gestionnaire de services.
/// EN — Entry point started by the service manager.
pub fn run_service() -> Result<(), String> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main).map_err(|e| e.to_string())
}

fn install_directory() -> Result<PathBuf, String> {
    // Program Files n'est modifiable que par les administrateurs : le service ne peut pas être détourné.
    let root = std::env::var_os("ProgramFiles").ok_or("ProgramFiles introuvable")?;
    Ok(PathBuf::from(root).join(INSTALL_FOLDER))
}

fn remove_service(manager: &ServiceManager) {
    let access = ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE;
    let Ok(service) = manager.open_service(SERVICE_NAME, access) else { return };
    let _ = service.stop();
    for _ in 0..50 {
        match service.query_status() {
            Ok(status) if status.current_state != ServiceState::Stopped => std::thread::sleep(Duration::from_millis(100)),
            _ => break,
        }
    }
    let _ = service.delete();
}

/// FR — Copie l'agent et WinDivert dans Program Files, puis crée et démarre le service.
/// EN — Copies the agent and WinDivert into Program Files, then creates and starts the service.
pub fn install() -> Result<(), String> {
    let access = ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE;
    let manager = ServiceManager::local_computer(None::<&str>, access).map_err(|e| e.to_string())?;
    remove_service(&manager);

    let source = std::env::current_exe().map_err(|e| e.to_string())?;
    let source_directory = source.parent().ok_or("dossier de l'agent introuvable")?;
    let directory = install_directory()?;
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let executable = directory.join("lanpulse-agent.exe");
    std::fs::copy(&source, &executable).map_err(|e| e.to_string())?;
    for file in PAYLOAD_FILES {
        let origin = [source_directory.join(file), source_directory.join("windivert").join(file)]
            .into_iter()
            .find(|path| path.exists())
            .ok_or_else(|| format!("{file} introuvable"))?;
        std::fs::copy(origin, directory.join(file)).map_err(|e| e.to_string())?;
    }

    let info = ServiceInfo {
        name: SERVICE_NAME.into(),
        display_name: SERVICE_LABEL.into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: executable,
        launch_arguments: vec!["service".into()],
        dependencies: vec![],
        account_name: None,
        account_password: None,
    };
    let service = manager.create_service(&info, ServiceAccess::START).map_err(|e| e.to_string())?;
    service.start::<&str>(&[]).map_err(|e| e.to_string())
}

/// FR — Arrête et supprime le service, puis ses fichiers.
/// EN — Stops and deletes the service, then its files.
pub fn uninstall() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT).map_err(|e| e.to_string())?;
    remove_service(&manager);
    let _ = std::fs::remove_dir_all(install_directory()?);
    Ok(())
}
