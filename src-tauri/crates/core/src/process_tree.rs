//! FR — Rattache chaque processus à son application : une application regroupe le
//!      processus lancé par l'utilisateur et tous ceux qu'il a créés.
//! EN — Maps each process to its application: an application groups the process
//!      started by the user and every process it created.

use std::collections::HashMap;

/// FR — Profondeur maximale de remontée, protection contre les boucles de parenté.
/// EN — Maximum climbing depth, a guard against parent loops.
const MAX_DEPTH: usize = 64;

/// FR — Processus qui lancent des programmes indépendants : ils ne sont jamais une application.
/// EN — Processes that start unrelated programs: they are never an application.
const SESSION_HOSTS: [&str; 39] = [
    "launchd", "launchd_sim", "kernel_task", "systemd", "init", "kthreadd", "login", "sshd", "sudo",
    "su", "tmux", "tmux: server", "screen", "bash", "zsh", "sh", "dash", "fish", "ksh", "nu",
    "explorer", "services", "wininit", "winlogon", "csrss", "smss", "svchost", "sihost", "cmd",
    "powershell", "pwsh", "conhost", "windowsterminal", "gnome-shell", "plasmashell", "gnome-terminal-server",
    "konsole", "xterm", "terminal",
];

/// FR — Ligne de la table des processus du système.
/// EN — Row of the system process table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub name: String,
    pub exe: Option<String>,
}

/// FR — Retire l'extension `.exe` éventuelle.
/// EN — Removes a possible `.exe` extension.
fn strip_exe(name: &str) -> &str {
    match name.len().checked_sub(4) {
        Some(cut) if name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(".exe") => &name[..cut],
        _ => name,
    }
}

/// FR — Dernier composant d'un chemin Unix ou Windows.
/// EN — Last component of a Unix or Windows path.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

/// FR — Nom du premier bundle `.app` du chemin : les aides imbriquées restent dans leur application.
/// EN — Name of the first `.app` bundle of the path: nested helpers stay inside their application.
fn bundle_name(exe: &str) -> Option<&str> {
    exe.split('/').find_map(|part| part.strip_suffix(".app")).filter(|name| !name.is_empty())
}

/// FR — Nom lisible d'un processus : le nom de son exécutable, plus fiable que le nom tronqué du système.
/// EN — Readable process name: the name of its executable, more reliable than the truncated system name.
fn display_name(process: &ProcessInfo) -> String {
    let from_exe = process.exe.as_deref().map(file_name).filter(|name| !name.is_empty());
    strip_exe(from_exe.unwrap_or(&process.name)).to_string()
}

/// FR — Libellé affiché pour un processus.
/// EN — Displayed label of a process.
pub fn process_label(process: &ProcessInfo) -> String {
    display_name(process)
}

fn is_session_host(process: &ProcessInfo) -> bool {
    let name = display_name(process).to_lowercase();
    if SESSION_HOSTS.contains(&name.as_str()) {
        return true;
    }
    // Les terminaux graphiques macOS lancent des programmes indépendants de l'application elle-même.
    process.exe.as_deref().and_then(bundle_name).is_some_and(|b| b == "Terminal" || b == "iTerm" || b == "iTerm2")
}

/// FR — Nom de l'application d'un processus, en remontant sa parenté jusqu'à un hôte de session.
/// EN — Application name of a process, climbing its parents up to a session host.
pub fn application_of(pid: u32, processes: &HashMap<u32, ProcessInfo>) -> Option<String> {
    let start = processes.get(&pid)?;
    if let Some(bundle) = start.exe.as_deref().and_then(bundle_name) {
        return Some(bundle.to_string());
    }
    let mut root = start;
    for _ in 0..MAX_DEPTH {
        let Some(parent) = root.parent_pid.filter(|p| *p != root.pid).and_then(|p| processes.get(&p)) else {
            break;
        };
        if is_session_host(parent) {
            break;
        }
        root = parent;
        if root.exe.as_deref().and_then(bundle_name).is_some() {
            break;
        }
    }
    Some(root.exe.as_deref().and_then(bundle_name).map_or_else(|| display_name(root), str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(rows: &[(u32, Option<u32>, &str, Option<&str>)]) -> HashMap<u32, ProcessInfo> {
        rows.iter()
            .map(|(pid, parent_pid, name, exe)| {
                (*pid, ProcessInfo { pid: *pid, parent_pid: *parent_pid, name: (*name).into(), exe: exe.map(Into::into) })
            })
            .collect()
    }

    #[test]
    fn nested_mac_helpers_belong_to_the_outer_bundle() {
        let helper = "/Applications/Google Chrome.app/Contents/Frameworks/Chrome.framework/Helpers/Google Chrome Helper.app/Contents/MacOS/Google Chrome Helper";
        let processes = table(&[(10, Some(1), "Google Chrome H", Some(helper))]);
        assert_eq!(application_of(10, &processes).as_deref(), Some("Google Chrome"));
    }

    #[test]
    fn children_climb_to_their_root_on_windows() {
        let processes = table(&[
            (1, None, "explorer.exe", Some(r"C:\Windows\explorer.exe")),
            (2, Some(1), "App.exe", Some(r"C:\Program Files\App\App.exe")),
            (3, Some(2), "worker.exe", Some(r"C:\Program Files\App\worker.exe")),
            (4, Some(3), "helper.exe", Some(r"C:\Program Files\App\helper.exe")),
        ]);
        assert_eq!(application_of(4, &processes).as_deref(), Some("App"));
    }

    #[test]
    fn a_program_started_from_a_shell_is_its_own_application() {
        let processes = table(&[
            (1, None, "launchd", Some("/sbin/launchd")),
            (2, Some(1), "Terminal", Some("/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal")),
            (3, Some(2), "zsh", Some("/bin/zsh")),
            (4, Some(3), "curl", Some("/usr/bin/curl")),
            (5, Some(4), "child", Some("/usr/bin/child")),
        ]);
        assert_eq!(application_of(4, &processes).as_deref(), Some("curl"));
        assert_eq!(application_of(5, &processes).as_deref(), Some("curl"));
    }

    #[test]
    fn bundle_parent_claims_a_plain_child() {
        let processes = table(&[
            (1, None, "launchd", Some("/sbin/launchd")),
            (2, Some(1), "Code", Some("/Applications/Visual Studio Code.app/Contents/MacOS/Electron")),
            (3, Some(2), "rg", Some("/opt/homebrew/bin/rg")),
        ]);
        assert_eq!(application_of(3, &processes).as_deref(), Some("Visual Studio Code"));
    }

    #[test]
    fn survives_loops_and_unknown_processes() {
        let processes = table(&[(1, Some(2), "a", None), (2, Some(1), "b", None)]);
        assert!(application_of(1, &processes).is_some());
        assert_eq!(application_of(99, &processes), None);
    }

    #[test]
    fn names_ignore_the_exe_extension() {
        assert_eq!(strip_exe("Chrome.EXE"), "Chrome");
        assert_eq!(strip_exe("curl"), "curl");
        assert_eq!(strip_exe("é"), "é");
    }
}
