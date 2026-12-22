//! FR — Table des processus du système et rattachement à leur application.
//! EN — System process table and mapping to their application.

use lanpulse_core::process_tree::{application_of, process_label, ProcessInfo};
use lanpulse_core::protocol::UNATTRIBUTED_NAME;
use std::collections::HashMap;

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

/// FR — Lecture de la table des processus sur macOS, par des appels système légers. Le chemin
///      du programme n'est relu que pour un nouveau processus, ou quand son nom court change :
///      c'est le signe qu'il a remplacé son programme (`exec`), comme `xpcproxy` qui devient le
///      service lancé. `sysinfo` relisait à chaque passage les arguments de chaque processus.
/// EN — Reading of the process table on macOS, through light system calls. The program path is
///      only read again for a new process, or when its short name changes: the sign that it
///      replaced its program (`exec`), like `xpcproxy` turning into the started service.
///      `sysinfo` read the arguments of every process again on each pass.
#[cfg(target_os = "macos")]
mod source {
    use lanpulse_core::process_tree::ProcessInfo;
    use std::collections::HashMap;
    use std::mem::size_of;

    struct Known {
        short_name: String,
        exe: Option<String>,
    }

    #[derive(Default)]
    pub struct Source {
        known: HashMap<u32, Known>,
    }

    fn list_pids() -> Vec<u32> {
        // SAFETY: un tampon nul demande seulement le nombre de processus.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }
        // Marge pour les processus créés entre les deux appels.
        let mut pids = vec![0 as libc::c_int; count as usize + 64];
        let bytes = (pids.len() * size_of::<libc::c_int>()) as libc::c_int;
        // SAFETY: `pids` peut recevoir `bytes` octets ; le retour est le nombre de PID écrits.
        let written = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(written.max(0) as usize);
        pids.into_iter().filter_map(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0).collect()
    }

    /// FR — Parent et nom court (16 caractères au plus), lisibles pour tous les comptes.
    /// EN — Parent and short name (16 characters at most), readable for every account.
    fn short_info(pid: u32) -> Option<(u32, String)> {
        let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdshortinfo>() as libc::c_int;
        // SAFETY: `info` a exactement la taille annoncée ; il n'est lu qu'après un retour complet.
        let read = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDT_SHORTBSDINFO, 0, (&mut info as *mut libc::proc_bsdshortinfo).cast(), size) };
        if read != size {
            return None;
        }
        let bytes: Vec<u8> = info.pbsi_comm.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
        Some((info.pbsi_ppid, String::from_utf8_lossy(&bytes).into_owned()))
    }

    fn exe_path(pid: u32) -> Option<String> {
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: `buffer` a la taille annoncée ; le retour est la longueur écrite.
        let len = unsafe { libc::proc_pidpath(pid as libc::c_int, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        (len > 0).then(|| String::from_utf8_lossy(&buffer[..len as usize]).into_owned())
    }

    impl Source {
        fn read(&self, pid: u32) -> Option<(ProcessInfo, Known)> {
            let (parent, short_name) = short_info(pid)?;
            let exe = match self.known.get(&pid) {
                Some(known) if known.short_name == short_name => known.exe.clone(),
                _ => exe_path(pid),
            };
            let info = ProcessInfo { pid, parent_pid: (parent > 0).then_some(parent), name: short_name.clone(), exe: exe.clone() };
            Some((info, Known { short_name, exe }))
        }

        /// FR — Tous les processus en cours.
        /// EN — Every running process.
        pub fn read_all(&mut self) -> HashMap<u32, ProcessInfo> {
            let mut rows = HashMap::new();
            let mut known = HashMap::new();
            for pid in list_pids() {
                if let Some((info, entry)) = self.read(pid) {
                    rows.insert(pid, info);
                    known.insert(pid, entry);
                }
            }
            self.known = known;
            rows
        }

        /// FR — Un seul processus, apparu depuis la dernière lecture.
        /// EN — A single process, started since the last reading.
        pub fn read_one(&mut self, pid: u32) -> Option<ProcessInfo> {
            let (info, entry) = self.read(pid)?;
            self.known.insert(pid, entry);
            Some(info)
        }
    }
}

/// FR — Lecture de la table des processus par `sysinfo`. Le chemin est relu à chaque fois : un
///      PID garde son numéro quand il remplace son programme (`exec`).
/// EN — Reading of the process table through `sysinfo`. The path is read again each time: a PID
///      keeps its number when it replaces its program (`exec`).
#[cfg(not(target_os = "macos"))]
mod source {
    use lanpulse_core::process_tree::ProcessInfo;
    use std::collections::HashMap;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    #[derive(Default)]
    pub struct Source {
        system: System,
    }

    impl Source {
        fn refresh(&mut self, selection: ProcessesToUpdate) {
            let refresh = ProcessRefreshKind::nothing().with_exe(UpdateKind::Always);
            self.system.refresh_processes_specifics(selection, true, refresh);
        }

        fn row(pid: &Pid, process: &sysinfo::Process) -> ProcessInfo {
            ProcessInfo {
                pid: pid.as_u32(),
                parent_pid: process.parent().map(Pid::as_u32),
                name: process.name().to_string_lossy().to_string(),
                exe: process.exe().map(|path| path.to_string_lossy().to_string()),
            }
        }

        pub fn read_all(&mut self) -> HashMap<u32, ProcessInfo> {
            self.refresh(ProcessesToUpdate::All);
            self.system.processes().iter().map(|(pid, process)| (pid.as_u32(), Self::row(pid, process))).collect()
        }

        pub fn read_one(&mut self, pid: u32) -> Option<ProcessInfo> {
            let pid = Pid::from_u32(pid);
            self.refresh(ProcessesToUpdate::Some(&[pid]));
            self.system.process(pid).map(|process| Self::row(&pid, process))
        }
    }
}

/// FR — Dernier état connu des processus. Un processus terminé garde son application, le
///      temps que ses derniers octets soient comptés.
/// EN — Last known state of processes. A finished process keeps its application while
///      its last bytes are being counted.
pub struct ProcessTable {
    source: source::Source,
    pub running: HashMap<u32, ProcessInfo>,
    applications: HashMap<u32, String>,
}

impl ProcessTable {
    /// FR — Crée une table lue une première fois.
    /// EN — Creates a table read a first time.
    pub fn new() -> Self {
        let mut table = Self { source: source::Source::default(), running: HashMap::new(), applications: HashMap::new() };
        table.refresh();
        table
    }

    fn with_owner(mut info: ProcessInfo) -> ProcessInfo {
        info.parent_pid = owner_of(info.pid, info.parent_pid);
        info
    }

    /// FR — Relit tous les processus.
    /// EN — Reads all processes again.
    pub fn refresh(&mut self) {
        self.running = self.source.read_all().into_iter().map(|(pid, info)| (pid, Self::with_owner(info))).collect();
        if self.applications.len() > REMEMBERED_APPLICATIONS {
            self.applications.clear(); // les PID sont recyclés par le système
        }
        for pid in self.running.keys() {
            if let Some(application) = application_of(*pid, &self.running) {
                self.applications.insert(*pid, application);
            }
        }
    }

    /// FR — Application et nom lisible d'un processus ; un processus très bref est relu aussitôt.
    /// EN — Application and readable name of a process; a very short one is read at once.
    pub fn identify(&mut self, pid: u32, fallback_name: &str) -> (String, String) {
        if pid == 0 {
            return (UNATTRIBUTED_NAME.to_string(), UNATTRIBUTED_NAME.to_string());
        }
        if !self.applications.contains_key(&pid) {
            if let Some(info) = self.source.read_one(pid) {
                self.running.insert(pid, Self::with_owner(info));
                if let Some(application) = application_of(pid, &self.running) {
                    self.applications.insert(pid, application);
                }
            }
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

    #[test]
    fn a_new_process_is_read_on_its_own() {
        let mut table = ProcessTable::new();
        let mut child = std::process::Command::new("/bin/sleep").arg("5").spawn().unwrap();
        let (application, label) = table.identify(child.id(), "?");
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(label, "sleep");
        assert!(!application.is_empty());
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
