//! FR — Table des processus du système et rattachement à leur application.
//! EN — System process table and mapping to their application.

use lanpulse_core::process_tree::{application_of, process_label, ProcessInfo};
use lanpulse_core::protocol::UNATTRIBUTED_NAME;
use std::collections::HashMap;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const REMEMBERED_APPLICATIONS: usize = 20_000;

/// FR — Processus dont dépend `pid`. Sur macOS, les services d'une application (réseau de
///      Safari, par exemple) sont lancés par le système : leur parent est `launchd`, et seul
///      le système sait quelle application en est responsable.
/// EN — Process `pid` depends on. On macOS, the services of an application (Safari networking,
///      for instance) are started by the system: their parent is `launchd`, and only the
///      system knows which application is responsible for them.
#[cfg(target_os = "macos")]
fn owner_of(pid: u32, parent: Option<u32>) -> Option<u32> {
    type ResponsiblePid = unsafe extern "C" fn(libc::pid_t) -> libc::pid_t;
    static LOOKUP: std::sync::OnceLock<Option<ResponsiblePid>> = std::sync::OnceLock::new();
    const LAUNCHD: u32 = 1;
    if parent != Some(LAUNCHD) {
        return parent;
    }
    let lookup = LOOKUP.get_or_init(|| {
        // SAFETY: le nom est une chaîne C ; l'adresse trouvée a cette signature dans libSystem.
        // Fonction non documentée : si elle disparaît, le parent habituel est gardé.
        unsafe {
            let symbol = libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_get_pid_responsible_for_pid".as_ptr());
            (!symbol.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, ResponsiblePid>(symbol))
        }
    });
    let Some(lookup) = lookup else { return parent };
    // SAFETY: appel sans pointeur ; un PID inconnu retourne une valeur négative.
    let responsible = u32::try_from(unsafe { lookup(pid as libc::pid_t) }).unwrap_or(0);
    if responsible > LAUNCHD && responsible != pid { Some(responsible) } else { parent }
}

#[cfg(not(target_os = "macos"))]
fn owner_of(_pid: u32, parent: Option<u32>) -> Option<u32> {
    parent
}

/// FR — Dernier état connu des processus. Un processus terminé garde son application, le
///      temps que ses derniers octets soient comptés.
/// EN — Last known state of processes. A finished process keeps its application while
///      its last bytes are being counted.
pub struct ProcessTable {
    system: System,
    pub running: HashMap<u32, ProcessInfo>,
    applications: HashMap<u32, String>,
}

impl ProcessTable {
    /// FR — Crée une table lue une première fois.
    /// EN — Creates a table read a first time.
    pub fn new() -> Self {
        let mut table = Self { system: System::new(), running: HashMap::new(), applications: HashMap::new() };
        table.refresh();
        table
    }

    fn refresh_system(&mut self, selection: ProcessesToUpdate) {
        // Relu à chaque fois : un PID garde son numéro quand il remplace son programme (`exec`).
        // Sur macOS, un service vu pendant son lancement resterait sinon « xpcproxy ».
        let refresh = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
        self.system.refresh_processes_specifics(selection, true, refresh);
    }

    fn rebuild(&mut self) {
        self.running = self
            .system
            .processes()
            .iter()
            .map(|(pid, process)| {
                let info = ProcessInfo {
                    pid: pid.as_u32(),
                    parent_pid: owner_of(pid.as_u32(), process.parent().map(Pid::as_u32)),
                    name: process.name().to_string_lossy().to_string(),
                    exe: process.exe().map(|path| path.to_string_lossy().to_string()),
                };
                (pid.as_u32(), info)
            })
            .collect();
        if self.applications.len() > REMEMBERED_APPLICATIONS {
            self.applications.clear(); // les PID sont recyclés par le système
        }
        for pid in self.running.keys() {
            if let Some(application) = application_of(*pid, &self.running) {
                self.applications.insert(*pid, application);
            }
        }
    }

    /// FR — Relit tous les processus.
    /// EN — Reads all processes again.
    pub fn refresh(&mut self) {
        self.refresh_system(ProcessesToUpdate::All);
        self.rebuild();
    }

    /// FR — Application et nom lisible d'un processus ; un processus très bref est relu aussitôt.
    /// EN — Application and readable name of a process; a very short one is read at once.
    pub fn identify(&mut self, pid: u32, fallback_name: &str) -> (String, String) {
        if pid == 0 {
            return (UNATTRIBUTED_NAME.to_string(), UNATTRIBUTED_NAME.to_string());
        }
        if !self.applications.contains_key(&pid) {
            self.refresh_system(ProcessesToUpdate::Some(&[Pid::from_u32(pid)]));
            self.rebuild();
        }
        let label = self.running.get(&pid).map_or_else(|| fallback_name.to_string(), process_label);
        let application = self.applications.get(&pid).cloned().unwrap_or_else(|| label.clone());
        (application, label)
    }

    /// FR — Application déjà connue d'un processus en cours.
    /// EN — Already known application of a running process.
    pub fn application(&self, pid: u32) -> Option<&str> {
        self.applications.get(&pid).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_process_that_replaces_its_program_gets_its_new_name() {
        let mut child = std::process::Command::new("/bin/sh").args(["-c", "/bin/sleep 1; exec /bin/sleep 20"]).spawn().unwrap();
        let pid = child.id();
        let mut table = ProcessTable::new();
        let before = process_label(&table.running[&pid]);
        std::thread::sleep(std::time::Duration::from_millis(1_800));
        table.refresh();
        let after = process_label(&table.running[&pid]);
        let _ = child.kill();
        let _ = child.wait();
        assert_ne!(before, "sleep");
        assert_eq!(after, "sleep");
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "mesure locale, dépend des applications ouvertes"]
    fn report_grouping_and_refresh_cost() {
        let mut table = ProcessTable::new();
        let started = std::time::Instant::now();
        for _ in 0..10 {
            table.refresh();
        }
        println!("{} processus, {:?} par lecture", table.running.len(), started.elapsed() / 10);
        for info in table.running.values().filter(|info| process_label(info).contains("WebKit") || process_label(info) == "nsurlsessiond") {
            println!("{} {} -> {:?}", info.pid, process_label(info), table.application(info.pid));
        }
    }
}
