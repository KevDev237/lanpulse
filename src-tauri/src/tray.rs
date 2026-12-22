//! Icône de la zone de notification (Windows, Linux) et de la barre de menus
//! (macOS), avec le débit en temps réel.

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::state::Snapshot;

pub struct TrayItems {
    pub rate: MenuItem<Wry>,
    pub network: MenuItem<Wry>,
    /// FR — Derniers textes affichés : un texte inchangé n'est pas renvoyé au système, qui
    ///      redessinerait la barre de menus pour rien.
    /// EN — Last displayed texts: an unchanged text is not sent again to the system, which
    ///      would redraw the menu bar for nothing.
    pub shown: std::sync::Mutex<(String, String)>,
}

pub fn human_rate(bps: f64) -> String {
    const U: [&str; 4] = ["o/s", "Ko/s", "Mo/s", "Go/s"];
    let mut v = bps;
    let mut i = 0;
    while v >= 1000.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v:.0} {}", U[i])
    } else if v < 10.0 {
        format!("{v:.1} {}", U[i])
    } else {
        format!("{v:.0} {}", U[i])
    }
}

/// FR — Ouvre la fenêtre principale, en la recréant si elle a été fermée. Sur macOS,
///      l'icône du Dock n'apparaît que tant que la fenêtre est ouverte.
/// EN — Opens the main window, creating it again if it was closed. On macOS, the Dock icon
///      only shows while the window is open.
pub fn show_main(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
    let window = match app.get_webview_window("main") {
        Some(window) => window,
        None => {
            let Some(config) = app.config().app.windows.iter().find(|w| w.label == "main") else { return };
            match tauri::WebviewWindowBuilder::from_config(app, config).and_then(|builder| builder.build()) {
                Ok(window) => window,
                Err(e) => {
                    eprintln!("[lanpulse] ouverture de la fenêtre : {e}");
                    return;
                }
            }
        }
    };
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// FR — Après la fermeture de la fenêtre, seule l'icône de la barre de menus reste (macOS).
/// EN — Once the window is closed, only the menu bar icon remains (macOS).
pub fn window_closed(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    #[cfg(not(target_os = "macos"))]
    let _ = app;
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let rate = MenuItem::with_id(app, "rate", "↓ 0 o/s   ↑ 0 o/s", false, None::<&str>)?;
    let network = MenuItem::with_id(app, "net", "Réseau : détection…", false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Ouvrir la fenêtre", true, None::<&str>)?;
    // Fermer la fenêtre ne coupe rien ; seul ce choix arrête la mesure jusqu'au prochain démarrage.
    let quit = MenuItem::with_id(app, "quit", "Arrêter LanPulse", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(app, &[&rate, &network, &sep, &open, &quit])?;

    // macOS : icône monochrome « template » qui s'adapte au thème de la barre.
    #[cfg(target_os = "macos")]
    let icon = Image::from_bytes(include_bytes!("../icons/tray-template.png"))?;
    #[cfg(not(target_os = "macos"))]
    let icon = Image::from_bytes(include_bytes!("../icons/tray.png"))?;

    let builder = TrayIconBuilder::with_id("main")
        .icon(icon)
        .tooltip("LanPulse")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main(app),
            "quit" => {
                if let Some(state) = app.try_state::<std::sync::Arc<crate::state::AppState>>() {
                    crate::monitor::flush(&state);
                }
                app.exit(0)
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    #[cfg(target_os = "macos")]
    let builder = builder.icon_as_template(true);
    builder.build(app)?;

    app.manage(TrayItems { rate, network, shown: Default::default() });
    Ok(())
}

pub fn update(app: &AppHandle, s: &Snapshot) {
    let down = human_rate(s.rate_rx);
    let up = human_rate(s.rate_tx);
    let Some(items) = app.try_state::<TrayItems>() else { return };
    let rates = format!("↓ {down}   ↑ {up}");
    let net = match &s.network {
        Some(n) => format!("{} · {} pair{} en ligne", n.name, s.peers_online, if s.peers_online > 1 { "s" } else { "" }),
        None => "Hors ligne".to_string(),
    };
    let mut shown = items.shown.lock().unwrap();
    if shown.1 != net {
        let _ = items.network.set_text(&net);
        shown.1 = net;
    }
    if shown.0 == rates {
        return;
    }
    let _ = items.rate.set_text(&rates);
    shown.0 = rates;
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(format!("LanPulse\n↓ {down}  ↑ {up}")));
        // Le débit est affiché directement dans la barre de menus macOS.
        #[cfg(target_os = "macos")]
        let _ = tray.set_title(Some(format!("↓{down} ↑{up}")));
    }
}
