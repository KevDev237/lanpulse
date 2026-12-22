//! FR — Lancement de LanPulse à l'ouverture de session, en arrière-plan : seule l'icône de la
//!      barre de menus (macOS) ou de la zone de notification (Windows, Linux) apparaît, et la
//!      mesure tourne sans fenêtre. Aucune dépendance : un LaunchAgent sur macOS, la clé `Run`
//!      du compte sur Windows, un fichier `autostart` sur Linux.
//! EN — Starts LanPulse at session login, in the background: only the menu bar (macOS) or
//!      notification area (Windows, Linux) icon appears, and measuring runs without a window.
//!      No dependency: a LaunchAgent on macOS, the account `Run` key on Windows, an
//!      `autostart` file on Linux.

use std::path::PathBuf;

/// FR — Argument passé au lancement automatique : pas de fenêtre au démarrage.
/// EN — Argument passed on automatic start: no window at startup.
pub const BACKGROUND_ARG: &str = "--background";

/// FR — Vrai si les arguments demandent un démarrage sans fenêtre.
/// EN — True when the arguments ask for a start without a window.
pub fn wants_background<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter().any(|arg| arg.as_ref() == BACKGROUND_ARG)
}

/// FR — Programme à relancer : l'AppImage elle-même sur Linux, sinon l'exécutable courant.
/// EN — Program to start again: the AppImage itself on Linux, otherwise the current executable.
fn program() -> Result<PathBuf, String> {
    #[cfg(target_os = "linux")]
    if let Some(image) = std::env::var_os("APPIMAGE") {
        return Ok(PathBuf::from(image));
    }
    std::env::current_exe().map_err(|e| e.to_string())
}

fn home() -> Result<PathBuf, String> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .ok_or_else(|| "Dossier personnel introuvable".to_string())
}

// ---------- macOS ----------

#[cfg(target_os = "macos")]
const LAUNCH_AGENT_LABEL: &str = "cm.lanpulse.app";

/// FR — Fichier du LaunchAgent dans le compte de l'utilisateur.
/// EN — LaunchAgent file in the user account.
#[cfg(target_os = "macos")]
pub fn entry_path() -> Result<PathBuf, String> {
    Ok(home()?.join("Library/LaunchAgents").join(format!("{LAUNCH_AGENT_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// FR — Contenu du LaunchAgent. Pas de `KeepAlive` : si l'application est mise à la
///      corbeille, launchd ne tente pas de la relancer en boucle.
/// EN — LaunchAgent content. No `KeepAlive`: when the application is trashed, launchd does
///      not try to start it again in a loop.
#[cfg(target_os = "macos")]
fn entry_content(program: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LAUNCH_AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array><string>{}</string><string>{BACKGROUND_ARG}</string></array>
  <key>RunAtLoad</key><true/>
  <key>LimitLoadToSessionType</key><string>Aqua</string>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
        xml_escape(program)
    )
}

// ---------- Linux ----------

/// FR — Fichier `.desktop` lu par l'environnement de bureau à l'ouverture de session.
/// EN — `.desktop` file read by the desktop environment at session login.
#[cfg(target_os = "linux")]
pub fn entry_path() -> Result<PathBuf, String> {
    let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).map_or_else(|| home().map(|h| h.join(".config")), Ok)?;
    Ok(config.join("autostart/cm.lanpulse.app.desktop"))
}

#[cfg(target_os = "linux")]
fn entry_content(program: &str) -> String {
    let quoted = program.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        "[Desktop Entry]\nType=Application\nName=LanPulse\nComment=Suivi de la consommation réseau\nExec=\"{quoted}\" {BACKGROUND_ARG}\nTerminal=false\nNoDisplay=true\nX-GNOME-Autostart-enabled=true\n"
    )
}

// ---------- macOS et Linux : un fichier ----------

#[cfg(not(windows))]
fn write_entry() -> Result<(), String> {
    let path = entry_path()?;
    let content = entry_content(&program()?.to_string_lossy());
    if std::fs::read_to_string(&path).ok().as_deref() == Some(content.as_str()) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, content).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn remove_entry() -> Result<(), String> {
    match std::fs::remove_file(entry_path()?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
fn entry_exists() -> bool {
    entry_path().is_ok_and(|path| path.exists())
}

// ---------- Windows : valeur de la clé Run du compte ----------

#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "LanPulse";

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn write_entry() -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let command = wide(&format!("\"{}\" {BACKGROUND_ARG}", program()?.display()));
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    // SAFETY: les chaînes sont terminées par zéro et vivent jusqu'à la fin de l'appel.
    let status = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), REG_SZ, command.as_ptr().cast(), (command.len() * 2) as u32)
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!("Registre inaccessible ({status})"))
    }
}

#[cfg(windows)]
fn remove_entry() -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, HKEY_CURRENT_USER};
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    // SAFETY: les chaînes sont terminées par zéro et vivent jusqu'à la fin de l'appel.
    let status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) };
    // 2 = ERROR_FILE_NOT_FOUND : déjà absente.
    if status == 0 || status == 2 {
        Ok(())
    } else {
        Err(format!("Registre inaccessible ({status})"))
    }
}

#[cfg(windows)]
fn entry_exists() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let (key, value) = (wide(RUN_KEY), wide(RUN_VALUE));
    // SAFETY: lecture de la seule taille, sans tampon de sortie.
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
    };
    status == 0
}

// ---------- Interface commune ----------

/// FR — Inscrit LanPulse au démarrage, ou met à jour le chemin après un déplacement de l'application.
///      Une version de développement ne s'inscrit jamais.
/// EN — Registers LanPulse at login, or updates the path after the application was moved.
///      A development build never registers itself.
pub fn enable() -> Result<(), String> {
    if cfg!(debug_assertions) {
        return Ok(());
    }
    write_entry()
}

/// FR — Retire LanPulse du démarrage.
/// EN — Removes LanPulse from login.
pub fn disable() -> Result<(), String> {
    remove_entry()
}

/// FR — Vrai si LanPulse est inscrit au démarrage.
/// EN — True when LanPulse is registered at login.
pub fn is_enabled() -> bool {
    entry_exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_argument_is_recognised() {
        assert!(wants_background(&["lanpulse", "--background"]));
        assert!(!wants_background(&["lanpulse"]));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn launch_agent_starts_hidden_and_escapes_the_path() {
        let plist = entry_content("/Applications/R&D/LanPulse.app/Contents/MacOS/lanpulse");
        assert!(plist.contains("<string>/Applications/R&amp;D/LanPulse.app/Contents/MacOS/lanpulse</string><string>--background</string>"));
        assert!(plist.contains("<key>RunAtLoad</key><true/>"));
        assert!(!plist.contains("KeepAlive"));
    }
}
