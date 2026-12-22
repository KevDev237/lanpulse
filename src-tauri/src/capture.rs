//! FR — Consommation par processus, sans bibliothèque à installer. Sur macOS, `nettop` la
//!      fournit sans droits ; sur Windows et Linux, l'agent système la remet à chaque échange.
//! EN — Per-process usage, with no library to install. On macOS, `nettop` provides it with
//!      no rights; on Windows and Linux, the system agent hands it over at each exchange.

use lanpulse_core::protocol::UsageBatch;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;

use crate::db::Bytes;

#[derive(Debug, Clone, Serialize, Default)]
pub struct CaptureStatus {
    pub active: bool,
    pub message: String,
    pub interface: Option<String>,
}

/// FR — Trafic d'un processus depuis le dernier relevé ; `local` en est la part échangée
///      avec le réseau local.
/// EN — Traffic of one process since the last reading; `local` is the part exchanged with
///      the local network.
#[derive(Debug, Clone, Default)]
pub struct ProcessDelta {
    pub name: String,
    pub bytes: Bytes,
    pub local: Bytes,
}

#[derive(Default)]
pub struct CaptureShared {
    per_process: Mutex<HashMap<u32, ProcessDelta>>,
    per_proto: Mutex<HashMap<String, Bytes>>,
    pub status: Mutex<CaptureStatus>,
}

impl CaptureShared {
    /// FR — Remet les mesures accumulées et repart de zéro.
    /// EN — Hands over the accumulated measurements and starts again from zero.
    pub fn drain(&self) -> (HashMap<u32, ProcessDelta>, HashMap<String, Bytes>) {
        let processes = std::mem::take(&mut *self.per_process.lock().unwrap());
        let protocols = std::mem::take(&mut *self.per_proto.lock().unwrap());
        (processes, protocols)
    }

    fn add_process(&self, pid: u32, name: &str, bytes: Bytes, local: Bytes) {
        let mut processes = self.per_process.lock().unwrap();
        let entry = processes.entry(pid).or_default();
        if entry.name.is_empty() {
            entry.name = name.to_string();
        }
        entry.bytes.add(bytes);
        entry.local.add(local);
    }

    /// FR — Ajoute la part locale d'un processus déjà compté (lignes de connexion de `nettop`).
    /// EN — Adds the local part of an already counted process (`nettop` connection lines).
    #[cfg(target_os = "macos")]
    fn add_local(&self, pid: u32, local: Bytes) {
        if let Some(entry) = self.per_process.lock().unwrap().get_mut(&pid) {
            entry.local.add(local);
        }
    }

    fn add_protocol(&self, name: &str, bytes: Bytes) {
        self.per_proto.lock().unwrap().entry(name.to_string()).or_default().add(bytes);
    }

    /// FR — Publie l'état de la mesure.
    /// EN — Publishes the measurement state.
    pub fn set_status(&self, active: bool, message: impl Into<String>) {
        let message = message.into();
        let mut status = self.status.lock().unwrap();
        // Appelé à chaque échange avec l'agent : l'interface n'est relue que si l'état change.
        if status.active != active || status.message != message || status.interface.is_none() {
            let interface = netdev::get_default_interface().ok().map(|i| i.name);
            *status = CaptureStatus { active, message, interface };
        }
    }

    /// FR — Oublie l'interface affichée après un changement de réseau.
    /// EN — Forgets the displayed interface after a network change.
    pub fn refresh_interface(&self) {
        let mut status = self.status.lock().unwrap();
        status.interface = netdev::get_default_interface().ok().map(|i| i.name);
    }

    /// FR — Intègre un lot remis par l'agent système.
    /// EN — Integrates a batch handed over by the system agent.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn ingest(&self, batch: UsageBatch) {
        for process in batch.processes {
            let local = Bytes { rx: process.local_rx, tx: process.local_tx };
            self.add_process(process.pid, &process.name, Bytes { rx: process.rx, tx: process.tx }, local);
        }
        for protocol in batch.protocols {
            self.add_protocol(&protocol.name, Bytes { rx: protocol.rx, tx: protocol.tx });
        }
        self.set_status(batch.capture_active, batch.capture_message);
    }
}

#[cfg(target_os = "macos")]
mod nettop_source {
    use super::CaptureShared;
    use crate::db::Bytes;
    use lanpulse_core::nettop::{parse_line, DeltaFilter, NettopLine, NETTOP_ARGS};
    use std::fs::File;
    use std::io::{BufRead, BufReader};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    use std::time::Duration;

    /// FR — Ouvre un pseudo-terminal brut. Dans un tube, `nettop` retient sa sortie jusqu'à
    ///      remplir son tampon ; sur un terminal, il livre chaque ligne aussitôt.
    /// EN — Opens a raw pseudo-terminal. In a pipe, `nettop` holds its output until its buffer
    ///      fills; on a terminal, it delivers each line at once.
    fn open_raw_pty() -> Result<(File, OwnedFd), String> {
        let (mut master, mut slave) = (0, 0);
        // SAFETY: les descripteurs de sortie sont valides ; les paramètres optionnels sont nuls.
        let status = unsafe {
            libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        if status != 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        // Sans FD_CLOEXEC, nettop hériterait du maître : le terminal ne se fermerait jamais.
        // SAFETY: les deux descripteurs viennent d'être ouverts par openpty.
        unsafe {
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
        }
        // SAFETY: openpty vient de créer ces descripteurs, dont on prend l'unique propriété.
        let (master, slave) = unsafe { (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        // SAFETY: `settings` est initialisé par tcgetattr avant d'être modifié.
        unsafe {
            use std::os::fd::AsRawFd;
            let mut settings: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(slave.as_raw_fd(), &mut settings) == 0 {
                libc::cfmakeraw(&mut settings);
                libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &settings);
            }
        }
        Ok((master, slave))
    }

    /// FR — Fait du pseudo-terminal le terminal de contrôle de `nettop` : si l'application
    ///      disparaît, même tuée brutalement, le système envoie SIGHUP et `nettop` s'arrête.
    /// EN — Makes the pseudo-terminal the controlling terminal of `nettop`: if the application
    ///      disappears, even when killed abruptly, the system sends SIGHUP and `nettop` stops.
    fn attach_to_terminal(command: &mut Command) {
        // SAFETY: n'appelle que setsid et ioctl, autorisés entre fork et exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 || libc::ioctl(libc::STDOUT_FILENO, libc::TIOCSCTTY as _, 0) == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    fn read_samples(shared: &CaptureShared) -> Result<(), String> {
        let (master, slave) = open_raw_pty()?;
        let mut command = Command::new("/usr/bin/nettop");
        // Entrée : un tube ouvert où rien n'est jamais écrit. Avec `/dev/null`, nettop relit sans
        // cesse une fin de fichier et occupe plus d'un cœur (mesuré : 137 % contre 0,3 %).
        command.args(NETTOP_ARGS).stdin(Stdio::piped()).stdout(Stdio::from(slave)).stderr(Stdio::null());
        attach_to_terminal(&mut command);
        let mut child = command.spawn().map_err(|e| e.to_string())?;
        let _silent_input = child.stdin.take();
        shared.set_status(true, "Mesure active");
        let mut filter = DeltaFilter::default();
        // Les lignes de connexion suivent celle de leur processus.
        let mut current_pid = None;
        // À la fermeture de l'application, le terminal disparaît et SIGHUP arrête nettop.
        for line in BufReader::new(master).lines() {
            let Ok(line) = line else { break };
            match filter.accept(parse_line(&line)) {
                Some(NettopLine::Process { pid, name, rx, tx }) => {
                    current_pid = (rx + tx > 0).then_some(pid);
                    if rx + tx > 0 {
                        shared.add_process(pid, &name, Bytes { rx, tx }, Bytes::default());
                    }
                }
                Some(NettopLine::Socket { proto, local, rx, tx }) if rx + tx > 0 => {
                    shared.add_protocol(&proto, Bytes { rx, tx });
                    if let (true, Some(pid)) = (local, current_pid) {
                        shared.add_local(pid, Bytes { rx, tx });
                    }
                }
                _ => {}
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        Err("nettop s'est arrêté".into())
    }

    /// FR — Lance la lecture de `nettop` et la relance si le programme s'arrête.
    /// EN — Starts reading `nettop` and restarts it if the program stops.
    pub fn spawn(shared: Arc<CaptureShared>) {
        std::thread::Builder::new()
            .name("capture".into())
            .spawn(move || loop {
                if let Err(message) = read_samples(&shared) {
                    shared.set_status(false, message);
                }
                std::thread::sleep(Duration::from_secs(5));
            })
            .expect("thread capture");
    }
}

/// FR — Démarre la mesure locale (macOS).
/// EN — Starts local measuring (macOS).
#[cfg(target_os = "macos")]
pub fn spawn(shared: std::sync::Arc<CaptureShared>) {
    nettop_source::spawn(shared);
}

/// FR — Rien à démarrer : l'agent système fournit les mesures.
/// EN — Nothing to start: the system agent provides the measurements.
#[cfg(not(target_os = "macos"))]
pub fn spawn(shared: std::sync::Arc<CaptureShared>) {
    shared.set_status(false, "Service LanPulse inactif");
}
