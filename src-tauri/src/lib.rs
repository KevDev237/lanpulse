mod agent_link;
mod autostart;
mod capture;
mod db;
mod limits;
mod monitor;
mod peers;
mod processes;
mod state;
mod tray;
mod uninstall;
mod wifi;

use lanpulse_core::protocol::{MAX_RATE_BYTES_PER_SEC, MAX_RULES};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};

use agent_link::{AgentLink, AgentStatus};
use db::{AccountingMode, AppDayRow, AppLimitRow, AppRow, DayRow, HourlyRow, NetworkRow, PeriodTotals, Person, ProcessUsageRow};
use limits::LimitLive;
use processes::ProcessTable;
use state::{now, AppState, Snapshot};

type S<'a> = State<'a, Arc<AppState>>;
type R<T> = Result<T, String>;

fn err<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

#[derive(Serialize)]
struct PeerView {
    device_id: String,
    device_name: String,
    os: String,
    network_id: String,
    network_name: String,
    online: bool,
    last_seen: i64,
    ip: Option<String>,
    rate_rx: f64,
    rate_tx: f64,
    totals: PeriodTotals,
    person_id: Option<i64>,
    is_self: bool,
}

/// FR — Processus présenté à la page Processus.
/// EN — Process shown on the Processes page.
#[derive(Serialize)]
struct ProcessView {
    pid: u32,
    parent_pid: Option<u32>,
    name: String,
    app: String,
    running: bool,
    rate_rx: f64,
    rate_tx: f64,
    rx: u64,
    tx: u64,
    local_rx: u64,
    local_tx: u64,
}

/// FR — Limite d'une application et son état courant.
/// EN — Limit of an application and its current state.
#[derive(Serialize)]
struct LimitView {
    #[serde(flatten)]
    limit: AppLimitRow,
    #[serde(flatten)]
    live: LimitLive,
}

/// FR — Limites saisies dans l'interface, exprimées en octets.
/// EN — Limits entered in the interface, expressed in bytes.
#[derive(Deserialize)]
struct LimitInput {
    app: String,
    enabled: bool,
    down_bytes_per_sec: Option<u64>,
    up_bytes_per_sec: Option<u64>,
    daily_quota_bytes: Option<u64>,
    monthly_quota_bytes: Option<u64>,
}

/// Les totaux d'un pair hors ligne ont été annoncés à la date `ts` : on remet
/// à zéro les périodes déjà écoulées depuis (jour, semaine, mois).
fn freshen(mut t: PeriodTotals, ts: i64) -> PeriodTotals {
    use chrono::{Datelike, Local, TimeZone};
    let Some(then) = Local.timestamp_opt(ts, 0).single().map(|d| d.date_naive()) else {
        return t;
    };
    let today = Local::now().date_naive();
    if then != today {
        t.day = Default::default();
    }
    if then.iso_week() != today.iso_week() {
        t.week = Default::default();
    }
    if (then.year(), then.month()) != (today.year(), today.month()) {
        t.month = Default::default();
    }
    t
}

#[tauri::command]
fn get_snapshot(state: S) -> Snapshot {
    state.snapshot()
}

#[tauri::command]
fn get_networks(state: S) -> R<Vec<NetworkRow>> {
    monitor::flush(&state);
    state.db.lock().unwrap().networks().map_err(err)
}

#[tauri::command]
fn rename_network(state: S, network_id: String, name: String) -> R<()> {
    state.db.lock().unwrap().rename_network(&network_id, name.trim()).map_err(err)
}

#[tauri::command]
fn set_quota(state: S, network_id: String, daily_mb: Option<u64>, monthly_mb: Option<u64>) -> R<()> {
    state.live.lock().unwrap().alerts_sent.clear();
    state
        .db
        .lock()
        .unwrap()
        .set_quota(&network_id, daily_mb, monthly_mb)
        .map_err(err)
}

#[tauri::command]
fn get_app_usage(state: S, network_id: Option<String>, period: String) -> R<Vec<AppRow>> {
    monitor::flush(&state);
    state.db.lock().unwrap().app_usage(network_id.as_deref(), &period).map_err(err)
}

#[tauri::command]
fn get_history(state: S, network_id: Option<String>, days: i64) -> R<Vec<DayRow>> {
    monitor::flush(&state);
    state
        .db
        .lock()
        .unwrap()
        .daily_history(network_id.as_deref(), days.clamp(1, 366))
        .map_err(err)
}

/// FR — Consommation par processus sur une période.
/// EN — Usage per process over a period.
#[tauri::command]
fn get_process_usage(state: S, network_id: Option<String>, period: String) -> R<Vec<ProcessUsageRow>> {
    monitor::flush(&state);
    state.db.lock().unwrap().process_usage(network_id.as_deref(), &period).map_err(err)
}

/// FR — Consommation journalière par application.
/// EN — Daily usage per application.
#[tauri::command]
fn get_app_history(state: S, network_id: Option<String>, days: i64) -> R<Vec<AppDayRow>> {
    monitor::flush(&state);
    state.db.lock().unwrap().app_daily_history(network_id.as_deref(), days.clamp(1, 366)).map_err(err)
}

/// FR — Consommation par heure.
/// EN — Hourly usage.
#[tauri::command]
fn get_hourly_usage(state: S, network_id: Option<String>, days: i64) -> R<Vec<HourlyRow>> {
    monitor::flush(&state);
    state.db.lock().unwrap().hourly_history(network_id.as_deref(), days.clamp(1, 366)).map_err(err)
}

/// FR — Processus en cours et processus terminés récemment avec une activité réseau.
/// EN — Running processes and recently finished ones that had network activity.
#[tauri::command]
fn get_processes(state: S) -> Vec<ProcessView> {
    let activity = state.live.lock().unwrap().process_activity.clone();
    let table = state.processes.lock().unwrap();
    let mut views: Vec<ProcessView> = table
        .running
        .values()
        .map(|info| {
            let seen = activity.get(&info.pid);
            ProcessView {
                pid: info.pid,
                parent_pid: info.parent_pid,
                name: lanpulse_core::process_tree::process_label(info),
                app: table.application(info.pid).unwrap_or(&info.name).to_string(),
                running: true,
                rate_rx: seen.map_or(0.0, |a| a.rate_rx),
                rate_tx: seen.map_or(0.0, |a| a.rate_tx),
                rx: seen.map_or(0, |a| a.bytes.rx),
                tx: seen.map_or(0, |a| a.bytes.tx),
                local_rx: seen.map_or(0, |a| a.local.rx),
                local_tx: seen.map_or(0, |a| a.local.tx),
            }
        })
        .collect();
    views.extend(activity.iter().filter(|(pid, _)| !table.running.contains_key(pid)).map(|(pid, a)| ProcessView {
        pid: *pid,
        parent_pid: None,
        name: a.name.clone(),
        app: a.app.clone(),
        running: false,
        rate_rx: a.rate_rx,
        rate_tx: a.rate_tx,
        rx: a.bytes.rx,
        tx: a.bytes.tx,
        local_rx: a.local.rx,
        local_tx: a.local.tx,
    }));
    views
}

/// FR — Limites enregistrées et leur état courant.
/// EN — Stored limits and their current state.
#[tauri::command]
fn get_limits(state: S) -> R<Vec<LimitView>> {
    monitor::flush(&state);
    let rows = state.db.lock().unwrap().app_limits().map_err(err)?;
    let live = state.limit_states.lock().unwrap();
    Ok(rows
        .into_iter()
        .map(|limit| {
            let current = live.get(&limit.app).cloned().unwrap_or_else(|| {
                let (used_day, used_month) = state.db.lock().unwrap().app_quota_usage(&limit.app);
                LimitLive { used_day, used_month, ..Default::default() }
            });
            LimitView { limit, live: current }
        })
        .collect())
}

fn valid_rate(rate: Option<u64>) -> bool {
    rate.is_none_or(|value| value > 0 && value <= MAX_RATE_BYTES_PER_SEC)
}

/// FR — Crée ou modifie la limite d'une application.
/// EN — Creates or updates the limit of an application.
#[tauri::command]
fn set_app_limit(state: S, limit: LimitInput) -> R<()> {
    let app = limit.app.trim().to_string();
    if app.is_empty() {
        return Err("Choisissez une application".into());
    }
    if !valid_rate(limit.down_bytes_per_sec) || !valid_rate(limit.up_bytes_per_sec) {
        return Err("Le débit doit être supérieur à zéro".into());
    }
    if limit.daily_quota_bytes == Some(0) || limit.monthly_quota_bytes == Some(0) {
        return Err("Le forfait doit être supérieur à zéro".into());
    }
    let empty = limit.down_bytes_per_sec.is_none()
        && limit.up_bytes_per_sec.is_none()
        && limit.daily_quota_bytes.is_none()
        && limit.monthly_quota_bytes.is_none();
    if empty {
        return Err("Indiquez au moins un débit ou un forfait".into());
    }
    let db = state.db.lock().unwrap();
    let existing = db.app_limits().map_err(err)?;
    if existing.len() >= MAX_RULES && !existing.iter().any(|row| row.app == app) {
        return Err(format!("{MAX_RULES} applications limitées au maximum"));
    }
    db.save_app_limit(&AppLimitRow {
        app,
        enabled: limit.enabled,
        down_bytes_per_sec: limit.down_bytes_per_sec,
        up_bytes_per_sec: limit.up_bytes_per_sec,
        daily_quota_bytes: limit.daily_quota_bytes,
        monthly_quota_bytes: limit.monthly_quota_bytes,
        unblocked_day: None,
        unblocked_month: None,
    })
    .map_err(err)
}

/// FR — Retire la limite d'une application.
/// EN — Removes the limit of an application.
#[tauri::command]
fn delete_app_limit(state: S, app: String) -> R<()> {
    state.db.lock().unwrap().delete_app_limit(&app).map_err(err)
}

/// FR — Rend le réseau à une application bloquée jusqu'à la fin de la période.
/// EN — Gives the network back to a blocked application until the period ends.
#[tauri::command]
fn unblock_app(state: S, app: String) -> R<()> {
    state.db.lock().unwrap().unblock_app(&app).map_err(err)
}

/// FR — État de l'agent système.
/// EN — System agent state.
#[tauri::command]
fn get_agent_status(state: S) -> AgentStatus {
    state.agent.status.lock().unwrap().clone()
}

/// FR — Installe l'agent système ; exécuté hors du fil principal car le système demande l'autorisation.
/// EN — Installs the system agent; runs off the main thread because the system asks for permission.
#[tauri::command(async)]
fn install_agent() -> R<()> {
    uninstall::install_agent()
}

/// FR — Lance le nettoyeur complet.
/// EN — Runs the full cleaner.
#[tauri::command(async)]
fn uninstall_everything(app: AppHandle) -> R<()> {
    uninstall::uninstall_everything(&app)
}

/// Liste des machines : celle-ci, les pairs en ligne et ceux déjà vus.
#[tauri::command]
fn get_peers(state: S) -> R<Vec<PeerView>> {
    let t = now();
    let assignments: HashMap<String, i64> = state.db.lock().unwrap().device_persons().map_err(err)?;
    let snap = state.snapshot();
    let mut out = vec![PeerView {
        device_id: state.device_id.clone(),
        device_name: snap.device_name.clone(),
        os: state.os.clone(),
        network_id: snap.network.as_ref().map(|n| n.id.clone()).unwrap_or_default(),
        network_name: snap.network.as_ref().map(|n| n.name.clone()).unwrap_or_default(),
        online: true,
        last_seen: t,
        ip: snap.network.as_ref().and_then(|n| n.local_ipv4.clone()),
        rate_rx: snap.rate_rx,
        rate_tx: snap.rate_tx,
        totals: snap.totals.clone(),
        person_id: assignments.get(&state.device_id).copied(),
        is_self: true,
    }];

    let live = state.peers.lock().unwrap();
    let db = state.db.lock().unwrap();
    let stored = db.peers().map_err(err)?;
    for row in stored {
        let (a, last_seen, ip) = match live.get(&row.device_id) {
            Some(p) => (p.announce.clone(), p.last_seen, Some(p.ip.clone())),
            None => match serde_json::from_str::<peers::Announce>(&row.payload) {
                Ok(a) => (a, row.last_seen, None),
                Err(_) => continue,
            },
        };
        let online = t - last_seen <= peers::ONLINE_SECS;
        out.push(PeerView {
            device_id: a.device_id.clone(),
            device_name: a.device_name,
            os: a.os,
            // Identifiant annoncé ramené au réseau tel que cette machine le connaît.
            network_id: db.network_for_alias(&a.network_id).unwrap_or(a.network_id),
            network_name: a.network_name,
            online,
            last_seen,
            ip,
            rate_rx: if online { a.rate_rx } else { 0.0 },
            rate_tx: if online { a.rate_tx } else { 0.0 },
            totals: freshen(a.totals, a.ts),
            person_id: assignments.get(&a.device_id).copied(),
            is_self: false,
        });
    }
    Ok(out)
}

#[tauri::command]
fn forget_peer(state: S, device_id: String) -> R<()> {
    state.peers.lock().unwrap().remove(&device_id);
    state.db.lock().unwrap().forget_peer(&device_id).map_err(err)
}

#[tauri::command]
fn get_persons(state: S) -> R<Vec<Person>> {
    state.db.lock().unwrap().persons().map_err(err)
}

#[tauri::command]
fn create_person(state: S, name: String) -> R<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Le nom est vide".into());
    }
    state.db.lock().unwrap().create_person(name).map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            "Cette personne existe déjà".to_string()
        } else {
            e.to_string()
        }
    })
}

#[tauri::command]
fn rename_person(state: S, id: i64, name: String) -> R<()> {
    state.db.lock().unwrap().rename_person(id, name.trim()).map_err(err)
}

#[tauri::command]
fn delete_person(state: S, id: i64) -> R<()> {
    state.db.lock().unwrap().delete_person(id).map_err(err)
}

#[tauri::command]
fn assign_device(state: S, device_id: String, person_id: Option<i64>) -> R<()> {
    state.db.lock().unwrap().assign_device(&device_id, person_id).map_err(err)
}

/// FR — Exclut une application des totaux, ou la compte malgré l'alerte. L'exclusion vaut à
///      partir de maintenant ; son trafic reste visible dans Applications et Processus.
/// EN — Excludes an application from the totals, or counts it despite the notice. The
///      exclusion applies from now on; its traffic stays visible in Applications and Processes.
#[tauri::command]
fn set_app_accounting(state: S, app: String, mode: AccountingMode) -> R<()> {
    let app = app.trim().to_string();
    if app.is_empty() {
        return Err("Application inconnue".into());
    }
    // Les octets déjà mesurés sont écrits avant que la règle change.
    monitor::flush(&state);
    state.db.lock().unwrap().set_app_accounting(&app, mode, now()).map_err(err)?;
    state.accounting.lock().unwrap().insert(app, mode);
    Ok(())
}

/// FR — Active ou arrête le partage de cette machine ; l'arrêt est annoncé aux autres.
/// EN — Enables or stops sharing this machine; stopping is announced to the others.
#[tauri::command]
fn set_sharing(state: S, enabled: bool) -> R<()> {
    let value = if enabled { "1" } else { "0" };
    state.db.lock().unwrap().set_setting("sharing_enabled", value).map_err(err)?;
    let was_enabled = state.sharing.swap(enabled, std::sync::atomic::Ordering::SeqCst);
    if was_enabled && !enabled {
        monitor::withdraw(&state);
    }
    if enabled && !was_enabled {
        // Le message de présence part au prochain passage de la boucle, sous 5 s.
        state.discovery.lock().unwrap().restart(now());
    }
    Ok(())
}

/// FR — Vrai si LanPulse démarre avec la session.
/// EN — True when LanPulse starts with the session.
#[tauri::command]
fn get_autostart() -> bool {
    autostart::is_enabled()
}

/// FR — Inscrit ou retire LanPulse du démarrage ; le choix est mémorisé.
/// EN — Registers or removes LanPulse from login; the choice is remembered.
#[tauri::command]
fn set_autostart(state: S, enabled: bool) -> R<()> {
    if enabled {
        autostart::enable()?;
    } else {
        autostart::disable()?;
    }
    state.db.lock().unwrap().set_setting("autostart_enabled", if enabled { "1" } else { "0" }).map_err(err)
}

#[tauri::command]
fn set_device_name(state: S, name: String) -> R<()> {
    let name = name.trim().chars().take(64).collect::<String>();
    if name.is_empty() {
        return Err("Le nom est vide".into());
    }
    state.db.lock().unwrap().set_setting("device_name", &name).map_err(err)?;
    *state.device_name.lock().unwrap() = name;
    Ok(())
}

fn build_state(app: &tauri::AppHandle) -> Result<Arc<AppState>, Box<dyn std::error::Error>> {
    let dir = app.path().app_data_dir()?;
    std::fs::create_dir_all(&dir)?;
    let db = db::Db::open(&dir.join("lanpulse.sqlite"))?;

    let device_id = match db.get_setting("device_id") {
        Some(id) => id,
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            db.set_setting("device_id", &id)?;
            id
        }
    };
    let device_name = db
        .get_setting("device_name")
        .unwrap_or_else(|| gethostname::gethostname().to_string_lossy().to_string());

    let sharing = db.get_setting("sharing_enabled").as_deref() != Some("0");
    // Actif par défaut ; réécrit à chaque lancement pour suivre un déplacement de l'application.
    if db.get_setting("autostart_enabled").as_deref() != Some("0") {
        if let Err(e) = autostart::enable() {
            eprintln!("[lanpulse] lancement au démarrage : {e}");
        }
    }
    let accounting = db.app_accounting()?;

    let sockets = peers::bind_all();

    Ok(Arc::new(AppState {
        device_id,
        device_name: Mutex::new(device_name),
        os: state::os_label(),
        db: Mutex::new(db),
        live: Mutex::new(Default::default()),
        capture: Arc::new(Default::default()),
        agent: Arc::new(AgentLink::default()),
        processes: Mutex::new(ProcessTable::new()),
        limit_states: Mutex::new(HashMap::new()),
        peers: Mutex::new(HashMap::new()),
        sockets,
        discovery: Mutex::new(Default::default()),
        sharing: std::sync::atomic::AtomicBool::new(sharing),
        accounting: Mutex::new(accounting),
    }))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // Un second lancement ouvre la fenêtre, sauf le lancement automatique de session.
            if !autostart::wants_background(&args) {
                tray::show_main(app);
            }
        }))
        .plugin(tauri_plugin_notification::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let state = build_state(&handle)?;
            app.manage(state.clone());
            // Un échec de l'icône (bureau sans zone de notification, droits)
            // ne doit pas empêcher l'application de démarrer.
            if let Err(e) = tray::create(&handle) {
                eprintln!("[lanpulse] icône de barre indisponible : {e}");
            }
            capture::spawn(state.capture.clone());
            agent_link::spawn(state.agent.clone(), state.capture.clone());
            monitor::spawn_receivers(state.clone());
            monitor::spawn(handle.clone(), state);
            // Lancé à l'ouverture de session : la mesure démarre sans fenêtre.
            let args: Vec<String> = std::env::args().collect();
            if autostart::wants_background(&args) {
                tray::window_closed(&handle);
            } else {
                tray::show_main(&handle);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // La fenêtre se ferme pour de bon et libère sa mémoire ; la mesure continue.
            if let WindowEvent::Destroyed = event {
                tray::window_closed(window.app_handle());
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            get_networks,
            rename_network,
            set_quota,
            get_app_usage,
            get_history,
            get_peers,
            forget_peer,
            get_persons,
            create_person,
            rename_person,
            delete_person,
            assign_device,
            set_device_name,
            set_sharing,
            set_app_accounting,
            get_autostart,
            set_autostart,
            get_process_usage,
            get_app_history,
            get_hourly_usage,
            get_processes,
            get_limits,
            set_app_limit,
            delete_app_limit,
            unblock_app,
            get_agent_status,
            install_agent,
            uninstall_everything
        ])
        .build(tauri::generate_context!())
        .expect("erreur au lancement de LanPulse")
        .run(|app, event| match event {
            // Sans fenêtre, LanPulse continue ; seul « Arrêter LanPulse » (code fourni) le termine.
            RunEvent::ExitRequested { code: None, api, .. } => api.prevent_exit(),
            // macOS : rouvrir l'application depuis le Finder ou le Launchpad affiche la fenêtre.
            #[cfg(target_os = "macos")]
            RunEvent::Reopen { .. } => tray::show_main(app),
            _ => {
                let _ = app;
            }
        });
}
