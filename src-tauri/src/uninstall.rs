//! FR — Installation de l'agent et nettoyeur de désinstallation : service, règles réseau,
//!      application, données et caches. Seule la partie système demande des droits.
//! EN — Agent installation and uninstall cleaner: service, network rules, application,
//!      data and caches. Only the system part needs rights.

use std::path::PathBuf;
use tauri::{AppHandle, Manager};

fn bundled_agent() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = if cfg!(windows) { "lanpulse-agent.exe" } else { "lanpulse-agent" };
    let agent = exe.with_file_name(name);
    if agent.exists() {
        Ok(agent)
    } else {
        Err("Agent LanPulse introuvable à côté de l'application".into())
    }
}

/// FR — Bundle `.app` contenant l'exécutable courant.
/// EN — `.app` bundle holding the current executable.
#[cfg(target_os = "macos")]
fn app_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    exe.ancestors().find(|path| path.extension().is_some_and(|e| e == "app")).map(PathBuf::from)
}

#[cfg(target_os = "macos")]
fn shell_quote(argument: &str) -> String {
    format!("'{}'", argument.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
fn applescript_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// FR — Lance l'agent avec le mot de passe administrateur, demandé par le système.
/// EN — Runs the agent with the administrator password, requested by the system.
#[cfg(target_os = "macos")]
fn run_elevated(agent: &std::path::Path, arguments: &[String]) -> Result<(), String> {
    let command = std::iter::once(agent.to_string_lossy().to_string())
        .chain(arguments.iter().cloned())
        .map(|part| shell_quote(&part))
        .collect::<Vec<_>>()
        .join(" ");
    let script = format!("do shell script {} with administrator privileges", applescript_string(&command));
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output()
        .map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// FR — Une AppImage est montée pour le seul utilisateur : root ne peut pas y lire l'agent,
///      qui est d'abord copié dans un dossier temporaire.
/// EN — An AppImage is mounted for its user only: root cannot read the agent there, so it
///      is first copied to a temporary folder.
#[cfg(target_os = "linux")]
fn agent_readable_by_root(agent: &std::path::Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    if std::env::var_os("APPIMAGE").is_none() {
        return Ok(agent.to_path_buf());
    }
    let copy = std::env::temp_dir().join(format!("lanpulse-agent-{}", uuid::Uuid::new_v4()));
    std::fs::copy(agent, &copy).map_err(|e| e.to_string())?;
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    Ok(copy)
}

#[cfg(target_os = "linux")]
fn run_elevated(agent: &std::path::Path, arguments: &[String]) -> Result<(), String> {
    let readable = agent_readable_by_root(agent)?;
    let output = std::process::Command::new("pkexec")
        .arg(&readable)
        .args(arguments)
        .output()
        .map_err(|e| e.to_string());
    if readable != agent {
        let _ = std::fs::remove_file(&readable);
    }
    let output = output?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

#[cfg(windows)]
fn run_elevated(agent: &std::path::Path, arguments: &[String]) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject, INFINITE};
    use windows_sys::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    let wide = |text: &std::ffi::OsStr| text.encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let verb = wide("runas".as_ref());
    let file = wide(agent.as_os_str());
    let parameters = wide(arguments.join(" ").as_ref());
    // SAFETY: la structure est remise à zéro puis renseignée avec des chaînes qui survivent à l'appel.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = parameters.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            return Err(format!("Autorisation refusée ({})", GetLastError()));
        }
        WaitForSingleObject(info.hProcess, INFINITE);
        let mut code = 1u32;
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        if code == 0 {
            Ok(())
        } else {
            Err(format!("L'agent a échoué (code {code})"))
        }
    }
}

/// FR — Installe le service système ; le système demande l'autorisation une fois.
/// EN — Installs the system service; the system asks for permission once.
pub fn install_agent() -> Result<(), String> {
    let agent = bundled_agent()?;
    let mut arguments = vec!["install".to_string()];
    #[cfg(unix)]
    {
        // SAFETY: getuid ne prend aucun argument et ne peut pas échouer.
        let uid = unsafe { libc::getuid() };
        arguments.extend(["--owner-uid".to_string(), uid.to_string()]);
    }
    #[cfg(target_os = "macos")]
    if let Some(bundle) = app_bundle() {
        arguments.extend(["--app-path".to_string(), bundle.to_string_lossy().to_string()]);
    }
    run_elevated(&agent, &arguments)
}

/// FR — Dossiers et fichiers de cette application dans le compte de l'utilisateur.
/// EN — Folders and files of this application in the user account.
fn user_paths(app: &AppHandle) -> Vec<PathBuf> {
    let resolver = app.path();
    let mut paths: Vec<PathBuf> = [
        resolver.app_data_dir(),
        resolver.app_local_data_dir(),
        resolver.app_cache_dir(),
        resolver.app_config_dir(),
        resolver.app_log_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    #[cfg(target_os = "macos")]
    if let Ok(home) = resolver.home_dir() {
        let library = home.join("Library");
        paths.extend([
            library.join("WebKit/cm.lanpulse.app"),
            library.join("HTTPStorages/cm.lanpulse.app"),
            library.join("Preferences/cm.lanpulse.app.plist"),
            library.join("Saved Application State/cm.lanpulse.app.savedState"),
        ]);
    }
    paths.sort();
    paths.dedup();
    paths
}

/// FR — Sur Windows, les fichiers ouverts ne peuvent être supprimés qu'après la fermeture de l'application.
/// EN — On Windows, open files can only be deleted once the application has closed.
#[cfg(windows)]
fn remove_user_paths(paths: &[PathBuf]) {
    use std::os::windows::process::CommandExt;
    let mut script = String::from("ping -n 4 127.0.0.1 >nul");
    for path in paths {
        script.push_str(&format!(" & rmdir /s /q \"{}\"", path.display()));
    }
    let _ = std::process::Command::new("cmd").args(["/c", &script]).creation_flags(0x0800_0000).spawn();
}

#[cfg(not(windows))]
fn remove_user_paths(paths: &[PathBuf]) {
    for path in paths {
        let _ = if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) };
    }
}

/// FR — Retire tout ce que LanPulse a installé ou écrit, puis ferme l'application.
/// EN — Removes everything LanPulse installed or wrote, then closes the application.
pub fn uninstall_everything(app: &AppHandle) -> Result<(), String> {
    #[cfg(windows)]
    {
        // Une installation complète possède son désinstalleur, qui lance le même nettoyage.
        let uninstaller = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("uninstall.exe");
        if uninstaller.exists() {
            let _ = crate::autostart::disable();
            std::process::Command::new(uninstaller).spawn().map_err(|e| e.to_string())?;
            app.exit(0);
            return Ok(());
        }
    }
    let agent = bundled_agent()?;
    let mut arguments = vec!["uninstall".to_string()];
    #[cfg(target_os = "macos")]
    if let Some(bundle) = app_bundle() {
        arguments.extend(["--remove-app".to_string(), bundle.to_string_lossy().to_string()]);
    }
    run_elevated(&agent, &arguments)?;
    let _ = crate::autostart::disable();
    remove_user_paths(&user_paths(app));
    app.exit(0);
    Ok(())
}
