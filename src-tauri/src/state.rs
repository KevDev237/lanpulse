//! État partagé entre le moniteur, la découverte des pairs et l'interface.

use serde::Serialize;
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::agent_link::AgentLink;
use crate::capture::{CaptureShared, CaptureStatus};
use crate::db::{AccountingMode, Bytes, Db, PeriodTotals};
use lanpulse_core::lan::is_mostly_local;
use lanpulse_core::protocol::UNATTRIBUTED_NAME;
use crate::limits::LimitLive;
use crate::peers::Announce;
use crate::processes::ProcessTable;
use crate::wifi::NetworkInfo;

pub const HISTORY_LEN: usize = 300; // 5 minutes à 1 point/s

#[derive(Debug, Clone, Serialize)]
pub struct Rate {
    pub name: String,
    pub rx: f64,
    pub tx: f64,
}

/// FR — Activité réseau d'un processus depuis le lancement de LanPulse.
/// EN — Network activity of a process since LanPulse started.
#[derive(Debug, Clone, Default)]
pub struct ProcessActivity {
    pub name: String,
    pub app: String,
    pub bytes: Bytes,
    pub local: Bytes,
    pub rate_rx: f64,
    pub rate_tx: f64,
    pub last_active: i64,
}

/// FR — Trafic d'une application depuis minuit (ou le lancement de LanPulse), dont la part locale.
/// EN — Traffic of an application since midnight (or LanPulse start), including the local part.
#[derive(Debug, Clone, Copy, Default)]
pub struct LocalShare {
    pub total: u64,
    pub local: u64,
}

/// FR — Application dont la consommation vient surtout du réseau local, sans choix enregistré.
/// EN — Application whose usage mostly comes from the local network, with no stored choice.
#[derive(Debug, Clone, Serialize)]
pub struct LocalNotice {
    pub app: String,
    pub local_bytes: u64,
    pub total_bytes: u64,
}

/// FR — Tranches de 500 ms gardées avant d'être comptées quand une application est exclue.
///      `nettop` attribue les octets environ une seconde après le compteur de l'interface.
/// EN — 500 ms slices held before being counted when an application is excluded.
///      `nettop` attributes bytes about one second after the interface counter.
const HELD_SLICES: usize = 4;
/// FR — Au-delà, une part exclue qui n'a rien trouvé à retirer est abandonnée.
/// EN — Beyond this, an excluded part that found nothing to remove is dropped.
const DEBT_SLICES: u32 = 6;

/// FR — Retire du trafic de l'interface les octets des applications exclues, malgré le
///      décalage entre les deux mesures. Sans exclusion, rien n'est retenu.
/// EN — Removes the bytes of excluded applications from interface traffic, despite the
///      lag between both measures. Without exclusion, nothing is held.
#[derive(Debug, Default)]
pub struct ExclusionLedger {
    held: VecDeque<Bytes>,
    debt: Bytes,
    idle_slices: u32,
}

fn pay(entry: &mut u64, debt: &mut u64) {
    let taken = (*entry).min(*debt);
    *entry -= taken;
    *debt -= taken;
}

impl ExclusionLedger {
    /// FR — Ajoute une tranche ; retourne les octets à compter maintenant.
    /// EN — Adds a slice; returns the bytes to count now.
    pub fn push(&mut self, interface: Bytes, excluded: Bytes, active: bool) -> Bytes {
        self.held.push_back(interface);
        if !active {
            self.debt = Bytes::default();
            let mut all = Bytes::default();
            self.held.drain(..).for_each(|slice| all.add(slice));
            return all;
        }
        self.debt.add(excluded);
        self.idle_slices = if excluded.total() > 0 { 0 } else { self.idle_slices + 1 };
        for slice in self.held.iter_mut() {
            pay(&mut slice.rx, &mut self.debt.rx);
            pay(&mut slice.tx, &mut self.debt.tx);
        }
        if self.idle_slices > DEBT_SLICES {
            self.debt = Bytes::default();
        }
        if self.held.len() > HELD_SLICES {
            self.held.pop_front().unwrap_or_default()
        } else {
            Bytes::default()
        }
    }
}

#[derive(Default)]
pub struct Live {
    pub network: Option<NetworkInfo>,
    pub session_id: Option<i64>,
    pub rate_rx: f64,
    pub rate_tx: f64,
    /// (timestamp, débit descendant, débit montant)
    pub history: VecDeque<(i64, f64, f64)>,
    /// Octets accumulés depuis la dernière écriture en table temporaire.
    pub pending: Bytes,
    /// FR — Octets par couple (application, processus) en attente d'écriture.
    /// EN — Bytes per (application, process) pair waiting to be written.
    pub pending_processes: HashMap<(String, String), Bytes>,
    /// FR — Octets de la seconde en cours, pour le calcul des débits.
    /// EN — Bytes of the current second, used to compute rates.
    pub second_apps: HashMap<String, Bytes>,
    pub second_protos: HashMap<String, Bytes>,
    pub second_processes: HashMap<u32, Bytes>,
    pub second_total: Bytes,
    /// Débit lissé par application et par protocole.
    pub app_rates: HashMap<String, (f64, f64)>,
    pub proto_rates: HashMap<String, (f64, f64)>,
    /// FR — Activité par PID.
    /// EN — Activity per PID.
    pub process_activity: HashMap<u32, ProcessActivity>,
    /// Alertes de quota déjà envoyées (clé = réseau + période + date).
    pub alerts_sent: HashSet<String>,
    /// FR — Part locale du trafic par application pour la journée `local_day`.
    /// EN — Local share of traffic per application for the day `local_day`.
    pub local_shares: HashMap<String, LocalShare>,
    pub local_day: String,
    pub exclusion: ExclusionLedger,
}

pub struct PeerLive {
    pub announce: Announce,
    pub last_seen: i64,
    pub ip: String,
}

pub struct AppState {
    pub device_id: String,
    pub device_name: Mutex<String>,
    pub os: String,
    pub db: Mutex<Db>,
    pub live: Mutex<Live>,
    pub capture: Arc<CaptureShared>,
    pub agent: Arc<AgentLink>,
    pub processes: Mutex<ProcessTable>,
    pub limit_states: Mutex<HashMap<String, LimitLive>>,
    pub peers: Mutex<HashMap<String, PeerLive>>,
    /// FR — Ports d'écoute ouverts ; le premier sert aussi à écrire.
    /// EN — Open listening ports; the first one is also used to write.
    pub sockets: Vec<UdpSocket>,
    pub discovery: Mutex<crate::peers::Discovery>,
    /// FR — Partage de cette machine avec les autres (réglage `sharing_enabled`).
    /// EN — Sharing of this machine with the others (`sharing_enabled` setting).
    pub sharing: AtomicBool,
    /// FR — Applications exclues des totaux ou comptées malgré l'alerte (table `app_accounting`).
    /// EN — Applications excluded from totals or counted despite the notice (`app_accounting` table).
    pub accounting: Mutex<HashMap<String, AccountingMode>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub network: Option<NetworkInfo>,
    pub rate_rx: f64,
    pub rate_tx: f64,
    pub history: Vec<(i64, f64, f64)>,
    pub apps: Vec<Rate>,
    pub protocols: Vec<Rate>,
    pub capture: CaptureStatus,
    pub totals: PeriodTotals,
    pub peers_online: usize,
    pub sharing_enabled: bool,
    /// FR — Vrai si une autre machine LanPulse a répondu : les annonces circulent.
    /// EN — True when another LanPulse machine answered: announcements are flowing.
    pub sharing_active: bool,
    pub local_notices: Vec<LocalNotice>,
    pub excluded_apps: Vec<String>,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub fn os_label() -> String {
    match std::env::consts::OS {
        "macos" => "macOS".into(),
        "windows" => "Windows".into(),
        "linux" => "Linux".into(),
        o => o.into(),
    }
}

fn sorted_rates(m: &HashMap<String, (f64, f64)>, limit: usize) -> Vec<Rate> {
    let mut v: Vec<Rate> = m
        .iter()
        .map(|(k, (rx, tx))| Rate { name: k.clone(), rx: *rx, tx: *tx })
        .filter(|r| r.rx + r.tx >= 1.0)
        .collect();
    v.sort_by(|a, b| (b.rx + b.tx).partial_cmp(&(a.rx + a.tx)).unwrap_or(std::cmp::Ordering::Equal));
    v.truncate(limit);
    v
}

impl AppState {
    /// Totaux du réseau courant, en incluant les octets pas encore écrits.
    pub fn current_totals(&self) -> PeriodTotals {
        let (net_id, pending) = {
            let l = self.live.lock().unwrap();
            (l.network.as_ref().map(|n| n.id.clone()), l.pending)
        };
        let Some(id) = net_id else { return PeriodTotals::default() };
        let mut t = self.db.lock().unwrap().period_totals(&id);
        t.day.add(pending);
        t.week.add(pending);
        t.month.add(pending);
        if t.session.until.is_none() {
            t.session.rx += pending.rx;
            t.session.tx += pending.tx;
        }
        t
    }

    /// FR — Applications à signaler : surtout locales aujourd'hui et sans choix enregistré.
    /// EN — Applications to report: mostly local today and with no stored choice.
    pub fn local_notices(&self) -> Vec<LocalNotice> {
        let accounting = self.accounting.lock().unwrap();
        let live = self.live.lock().unwrap();
        let mut notices: Vec<LocalNotice> = live
            .local_shares
            .iter()
            .filter(|(app, share)| {
                app.as_str() != UNATTRIBUTED_NAME && !accounting.contains_key(*app) && is_mostly_local(share.local, share.total)
            })
            .map(|(app, share)| LocalNotice { app: app.clone(), local_bytes: share.local, total_bytes: share.total })
            .collect();
        notices.sort_by(|a, b| b.local_bytes.cmp(&a.local_bytes));
        notices
    }

    /// FR — Applications dont le trafic n'entre pas dans les totaux.
    /// EN — Applications whose traffic is left out of the totals.
    pub fn excluded_apps(&self) -> Vec<String> {
        let mut apps: Vec<String> = self
            .accounting
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, mode)| **mode == AccountingMode::Excluded)
            .map(|(app, _)| app.clone())
            .collect();
        apps.sort();
        apps
    }

    pub fn snapshot(&self) -> Snapshot {
        let totals = self.current_totals();
        let local_notices = self.local_notices();
        let excluded_apps = self.excluded_apps();
        let peers_online = {
            let net = self.live.lock().unwrap().network.as_ref().map(|n| (n.id.clone(), n.link_id.clone()));
            let t = now();
            let announced: Vec<String> = self
                .peers
                .lock()
                .unwrap()
                .values()
                .filter(|p| t - p.last_seen <= crate::peers::ONLINE_SECS)
                .map(|p| p.announce.network_id.clone())
                .collect();
            match net {
                None => 0,
                Some((id, link_id)) => {
                    let db = self.db.lock().unwrap();
                    announced
                        .iter()
                        .filter(|other| **other == link_id || db.network_for_alias(other).as_deref() == Some(id.as_str()))
                        .count()
                }
            }
        };
        let l = self.live.lock().unwrap();
        Snapshot {
            device_id: self.device_id.clone(),
            device_name: self.device_name.lock().unwrap().clone(),
            os: self.os.clone(),
            network: l.network.clone(),
            rate_rx: l.rate_rx,
            rate_tx: l.rate_tx,
            history: l.history.iter().copied().collect(),
            apps: sorted_rates(&l.app_rates, 25),
            protocols: sorted_rates(&l.proto_rates, 8),
            capture: self.capture.status.lock().unwrap().clone(),
            totals,
            peers_online,
            sharing_enabled: self.sharing.load(Ordering::SeqCst),
            sharing_active: self.sharing.load(Ordering::SeqCst) && self.discovery.lock().unwrap().is_active(now()),
            local_notices,
            excluded_apps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn b(rx: u64) -> Bytes {
        Bytes { rx, tx: 0 }
    }

    #[test]
    fn late_attribution_is_removed_from_earlier_interface_bytes() {
        let mut ledger = ExclusionLedger::default();
        let mut counted = 0;
        // L'interface voit 3 Mo d'abord ; nettop les attribue à l'application exclue ensuite.
        for (interface, excluded) in [(b(1_000_000), b(0)), (b(1_000_000), b(0)), (b(1_000_100), b(2_000_000)), (b(100), b(1_000_000))] {
            counted += ledger.push(interface, excluded, true).rx;
        }
        // 4 tranches restent retenues : 12 tranches ensuite en font sortir 8.
        for _ in 0..12 {
            counted += ledger.push(b(50), b(0), true).rx;
        }
        assert_eq!(counted, 100 + 100 + 8 * 50);
    }

    #[test]
    fn nothing_is_held_without_exclusion() {
        let mut ledger = ExclusionLedger::default();
        assert_eq!(ledger.push(b(700), b(0), false).rx, 700);
    }

    #[test]
    fn unpaid_debt_expires_instead_of_eating_later_traffic() {
        let mut ledger = ExclusionLedger::default();
        ledger.push(b(0), b(5_000), true);
        let mut counted = 0;
        for _ in 0..20 {
            counted += ledger.push(b(100), b(0), true).rx;
        }
        // Au plus 11 tranches remboursent la dette, puis elle expire ; 4 tranches restent retenues.
        assert!((500..2_000).contains(&counted), "{counted}");
    }
}
