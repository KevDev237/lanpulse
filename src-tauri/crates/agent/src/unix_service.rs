//! FR — Service macOS et Linux : socket local réservé au propriétaire, installation et retrait.
//!      Le binaire est copié dans un dossier système : un service root ne doit jamais
//!      exécuter un fichier modifiable par l'utilisateur.
//! EN — macOS and Linux service: local socket reserved to its owner, installation and removal.
//!      The binary is copied to a system folder: a root service must never run a file the
//!      user can modify.

use lanpulse_core::protocol::UNIX_SOCKET_PATH;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::server::AgentCore;
use crate::usage::UsageCollector;

static STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn request_stop(_signal: libc::c_int) {
    STOP_REQUESTED.store(true, Ordering::SeqCst);
}

#[cfg(target_os = "macos")]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let (mut uid, mut gid) = (0, 0);
    // SAFETY: le descripteur est valide et les deux pointeurs visent des variables locales.
    let status = unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) };
    (status == 0).then_some(uid)
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> Option<u32> {
    let mut credentials: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: le tampon et sa taille correspondent à la structure attendue par SO_PEERCRED.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut credentials as *mut _ as *mut libc::c_void,
            &mut size,
        )
    };
    (status == 0).then_some(credentials.uid)
}

/// FR — Exécute l'agent jusqu'à son arrêt par le système.
/// EN — Runs the agent until the system stops it.
pub fn run(owner_uid: u32, app_path: Option<&str>) -> Result<(), String> {
    // SAFETY: le gestionnaire ne fait qu'écrire un booléen atomique.
    unsafe {
        libc::signal(libc::SIGTERM, request_stop as extern "C" fn(libc::c_int) as libc::sighandler_t);
        libc::signal(libc::SIGINT, request_stop as extern "C" fn(libc::c_int) as libc::sighandler_t);
    }
    let usage = Arc::new(UsageCollector::default());
    let core = AgentCore::new(Arc::clone(&usage));
    crate::platform::spawn_capture(usage);
    core.spawn_watchdog();
    core.spawn_port_watch();
    spawn_orphan_watch(Arc::clone(&core), owner_uid, app_path);

    let _ = std::fs::remove_file(UNIX_SOCKET_PATH);
    let listener = UnixListener::bind(UNIX_SOCKET_PATH).map_err(|e| e.to_string())?;
    // L'accès réel est contrôlé par l'identité du client, vérifiée à chaque connexion.
    std::fs::set_permissions(UNIX_SOCKET_PATH, std::fs::Permissions::from_mode(0o666)).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;

    while !STOP_REQUESTED.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                if !peer_uid(&stream).is_some_and(|uid| uid == 0 || uid == owner_uid) {
                    continue;
                }
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let Ok(writer) = stream.try_clone() else { continue };
                let core = Arc::clone(&core);
                std::thread::spawn(move || core.serve_connection(stream, writer));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    core.clear();
    let _ = std::fs::remove_file(UNIX_SOCKET_PATH);
    Ok(())
}

fn require_root() -> Result<(), String> {
    // SAFETY: geteuid ne prend aucun argument et ne peut pas échouer.
    if unsafe { libc::geteuid() } == 0 {
        Ok(())
    } else {
        Err("administrator rights required".into())
    }
}

fn run_quiet(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn copy_self(destination: &Path) -> Result<(), String> {
    let source = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if source != destination {
        let _ = std::fs::remove_file(destination);
        std::fs::copy(&source, destination).map_err(|e| e.to_string())?;
    }
    std::fs::set_permissions(destination, std::fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())
}

/// FR — Sur macOS, une application se désinstalle en la jetant, sans prévenir personne : si
///      elle disparaît, le service se retire lui-même et ne laisse aucun élément système.
/// EN — On macOS an application is uninstalled by trashing it, without telling anyone: if
///      it disappears, the service removes itself and leaves no system item behind.
#[cfg(target_os = "macos")]
fn spawn_orphan_watch(core: Arc<AgentCore>, owner_uid: u32, app_path: Option<&str>) {
    let Some(app_path) = app_path.map(std::path::PathBuf::from) else { return };
    std::thread::spawn(move || {
        let mut missing_checks = 0;
        loop {
            std::thread::sleep(ORPHAN_CHECK_INTERVAL);
            missing_checks = if app_path.exists() { 0 } else { missing_checks + 1 };
            if missing_checks >= ORPHAN_CHECKS_BEFORE_REMOVAL {
                core.clear();
                let _ = std::fs::remove_file(DAEMON_PLIST);
                let _ = std::fs::remove_file(AGENT_BINARY);
                let _ = std::fs::remove_file(UNIX_SOCKET_PATH);
                remove_login_item(owner_uid, &app_path);
                // Dernière étape : launchd met fin à ce processus.
                run_quiet("/bin/launchctl", &["bootout", DAEMON_TARGET]);
                std::process::exit(0);
            }
        }
    });
}

/// FR — Retire le lancement à l'ouverture de session de l'utilisateur, s'il vise bien
///      l'application disparue.
/// EN — Removes the user's login item, when it does point to the vanished application.
#[cfg(target_os = "macos")]
fn remove_login_item(owner_uid: u32, app_path: &Path) {
    // SAFETY: getpwuid renvoie une entrée statique ou nulle, lue aussitôt.
    let home = unsafe {
        let entry = libc::getpwuid(owner_uid);
        if entry.is_null() || (*entry).pw_dir.is_null() {
            return;
        }
        std::ffi::CStr::from_ptr((*entry).pw_dir).to_string_lossy().to_string()
    };
    let item = Path::new(&home).join("Library/LaunchAgents/cm.lanpulse.app.plist");
    let target = app_path.to_string_lossy();
    if std::fs::read_to_string(&item).is_ok_and(|content| content.contains(target.as_ref())) {
        let _ = std::fs::remove_file(item);
    }
}

/// FR — Sans objet sur Linux : le gestionnaire de paquets lance le nettoyage.
/// EN — Not applicable on Linux: the package manager runs the cleanup.
#[cfg(target_os = "linux")]
fn spawn_orphan_watch(_core: Arc<AgentCore>, _owner_uid: u32, _app_path: Option<&str>) {}

#[cfg(target_os = "macos")]
const ORPHAN_CHECK_INTERVAL: Duration = Duration::from_secs(60);
#[cfg(target_os = "macos")]
const ORPHAN_CHECKS_BEFORE_REMOVAL: u32 = 3;
#[cfg(target_os = "macos")]
const AGENT_BINARY: &str = "/Library/PrivilegedHelperTools/cm.lanpulse.agent";
#[cfg(target_os = "macos")]
const DAEMON_PLIST: &str = "/Library/LaunchDaemons/cm.lanpulse.agent.plist";
#[cfg(target_os = "macos")]
const DAEMON_TARGET: &str = "system/cm.lanpulse.agent";

/// FR — Arrête le service et attend que launchd l'ait vraiment retiré : `bootout` rend la main
///      avant la fin, et un `bootstrap` trop rapide échoue (constaté lors d'une mise à jour).
/// EN — Stops the service and waits until launchd has really removed it: `bootout` returns
///      before it is done, and a too early `bootstrap` fails (observed during an update).
#[cfg(target_os = "macos")]
fn stop_service() {
    run_quiet("/bin/launchctl", &["bootout", DAEMON_TARGET]);
    for _ in 0..50 {
        if !run_quiet("/bin/launchctl", &["print", DAEMON_TARGET]) {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// FR — Enregistre le service, avec quelques nouvelles tentatives espacées.
/// EN — Registers the service, with a few spaced retries.
#[cfg(target_os = "macos")]
fn start_service() -> Result<(), String> {
    for attempt in 1..=5u64 {
        if run_quiet("/bin/launchctl", &["bootstrap", "system", DAEMON_PLIST]) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500 * attempt));
    }
    Err("launchctl bootstrap failed".into())
}

/// FR — Installe et démarre le service launchd.
/// EN — Installs and starts the launchd service.
#[cfg(target_os = "macos")]
pub fn install(owner_uid: u32, app_path: Option<&str>) -> Result<(), String> {
    require_root()?;
    stop_service();
    copy_self(Path::new(AGENT_BINARY))?;
    let app_arguments = app_path.map_or_else(String::new, |path| {
        format!("<string>--app-path</string><string>{}</string>", xml_escape(path))
    });
    let plist = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>cm.lanpulse.agent</string>
  <key>ProgramArguments</key>
  <array><string>{AGENT_BINARY}</string><string>run</string><string>--owner-uid</string><string>{owner_uid}</string>{app_arguments}</array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
"#
    );
    std::fs::write(DAEMON_PLIST, plist).map_err(|e| e.to_string())?;
    std::fs::set_permissions(DAEMON_PLIST, std::fs::Permissions::from_mode(0o644)).map_err(|e| e.to_string())?;
    start_service()
}

#[cfg(target_os = "macos")]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// FR — Arrête le service, retire ses fichiers et, sur demande, l'application elle-même.
/// EN — Stops the service, removes its files and, on request, the application itself.
#[cfg(target_os = "macos")]
pub fn uninstall(remove_app: Option<&str>) -> Result<(), String> {
    require_root()?;
    // L'arrêt du service retire aussi l'ancre pf et les tuyaux dummynet.
    stop_service();
    let _ = std::fs::remove_file(DAEMON_PLIST);
    let _ = std::fs::remove_file(AGENT_BINARY);
    let _ = std::fs::remove_file(UNIX_SOCKET_PATH);
    if let Some(path) = remove_app {
        let path = Path::new(path);
        // Commande lancée avec les droits administrateur : seul le bundle LanPulse est accepté.
        if path.file_name().is_none_or(|name| name != "LanPulse.app") {
            return Err("unexpected application path".into());
        }
        std::fs::remove_dir_all(path).map_err(|e| e.to_string())?;
        run_quiet("/usr/sbin/pkgutil", &["--forget", "cm.lanpulse.app"]);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
const AGENT_BINARY: &str = "/usr/local/libexec/lanpulse-agent";
#[cfg(target_os = "linux")]
const UNIT_FILE: &str = "/etc/systemd/system/lanpulse-agent.service";

/// FR — Installe et démarre le service systemd.
/// EN — Installs and starts the systemd service.
#[cfg(target_os = "linux")]
pub fn install(owner_uid: u32, _app_path: Option<&str>) -> Result<(), String> {
    require_root()?;
    run_quiet("/usr/bin/systemctl", &["stop", "lanpulse-agent"]);
    copy_self(Path::new(AGENT_BINARY))?;
    let unit = format!(
        "[Unit]\nDescription=LanPulse network agent\nAfter=network.target\n\n[Service]\nExecStart={AGENT_BINARY} run --owner-uid {owner_uid}\nRestart=on-failure\nNoNewPrivileges=true\nProtectHome=true\nPrivateTmp=true\n\n[Install]\nWantedBy=multi-user.target\n"
    );
    std::fs::write(UNIT_FILE, unit).map_err(|e| e.to_string())?;
    run_quiet("/usr/bin/systemctl", &["daemon-reload"]);
    if run_quiet("/usr/bin/systemctl", &["enable", "--now", "lanpulse-agent"]) {
        Ok(())
    } else {
        Err("systemctl enable failed".into())
    }
}

/// FR — Arrête et retire le service systemd.
/// EN — Stops and removes the systemd service.
#[cfg(target_os = "linux")]
pub fn uninstall(_remove_app: Option<&str>) -> Result<(), String> {
    require_root()?;
    run_quiet("/usr/bin/systemctl", &["disable", "--now", "lanpulse-agent"]);
    let _ = std::fs::remove_file(UNIT_FILE);
    let _ = std::fs::remove_file(AGENT_BINARY);
    let _ = std::fs::remove_file(UNIX_SOCKET_PATH);
    run_quiet("/usr/bin/systemctl", &["daemon-reload"]);
    Ok(())
}
