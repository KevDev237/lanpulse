//! FR — Agent système de LanPulse : seul composant privilégié. Il applique les limites
//!      réseau et, sur Windows et Linux, mesure le trafic. Il n'exécute aucune commande
//!      reçue : il n'accepte qu'un plan chiffré et validé.
//! EN — LanPulse system agent: the only privileged component. It enforces network limits
//!      and, on Windows and Linux, measures traffic. It never runs a received command:
//!      it only accepts a numeric, validated plan.

#[cfg(not(target_os = "macos"))]
mod attribution;
mod ports;
mod server;
mod usage;

#[cfg(target_os = "macos")]
#[path = "platform_macos.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "platform_linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "platform_windows.rs"]
mod platform;
#[cfg(windows)]
mod windivert;

#[cfg(unix)]
mod unix_service;

const USAGE_TEXT: &str =
    "usage: lanpulse-agent run --owner-uid <uid> [--app-path <path>] | install --owner-uid <uid> [--app-path <path>] | uninstall [--remove-app <path>]";

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    let position = args.iter().position(|a| a == name)?;
    args.get(position + 1).map(String::as_str)
}

#[cfg(unix)]
fn owner_uid(args: &[String]) -> Result<u32, String> {
    option_value(args, "--owner-uid").and_then(|v| v.parse().ok()).ok_or_else(|| USAGE_TEXT.to_string())
}

#[cfg(unix)]
fn dispatch(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("run") => unix_service::run(owner_uid(args)?, option_value(args, "--app-path")),
        Some("install") => unix_service::install(owner_uid(args)?, option_value(args, "--app-path")),
        Some("uninstall") => unix_service::uninstall(option_value(args, "--remove-app")),
        _ => Err(USAGE_TEXT.to_string()),
    }
}

#[cfg(windows)]
fn dispatch(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("run") => platform::run_console(),
        Some("service") => platform::run_service(),
        Some("install") => platform::install(),
        Some("uninstall") => {
            let _ = option_value(args, "--remove-app");
            platform::uninstall()
        }
        _ => Err(USAGE_TEXT.to_string()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(message) = dispatch(&args) {
        eprintln!("lanpulse-agent: {message}");
        std::process::exit(1);
    }
}
