//! FR — Moteur de limites : chaque seconde, il regroupe les processus de chaque application,
//!      évalue les forfaits et remet à l'agent un plan portant sur tous ces processus.
//! EN — Limits engine: every second, it groups the processes of each application, evaluates
//!      quotas and hands the agent a plan covering all those processes.

use lanpulse_core::limits::{blocking_period, QuotaPeriod, QuotaUsage};
use lanpulse_core::protocol::{EnforcementPlan, LimitRule, ProcessPorts, MAX_PIDS_PER_RULE, MAX_RULES};
use netstat2::{get_sockets_info, AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;

use crate::db::{today, AppLimitRow};
use crate::state::AppState;

/// FR — État courant d'une limite, affiché dans l'interface.
/// EN — Current state of a limit, shown in the interface.
#[derive(Debug, Clone, Default, Serialize)]
pub struct LimitLive {
    pub blocked_by: Option<QuotaPeriod>,
    pub used_day: u64,
    pub used_month: u64,
    pub process_count: usize,
    pub connection_ports: usize,
}

/// FR — Ports visibles sans droits, pour un agent plus ancien qui ne les cherche pas lui-même.
/// EN — Ports visible without rights, for an older agent that does not look them up itself.
fn ports_by_pid() -> HashMap<u32, ProcessPorts> {
    let families = AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6;
    let protocols = ProtocolFlags::TCP | ProtocolFlags::UDP;
    let mut ports: HashMap<u32, ProcessPorts> = HashMap::new();
    let Ok(sockets) = get_sockets_info(families, protocols) else { return ports };
    for socket in sockets {
        for pid in &socket.associated_pids {
            let sets = ports.entry(*pid).or_default();
            match &socket.protocol_socket_info {
                ProtocolSocketInfo::Tcp(tcp) => sets.tcp.insert(tcp.local_port),
                ProtocolSocketInfo::Udp(udp) => sets.udp.insert(udp.local_port),
            };
        }
    }
    ports
}

fn quota_usages(limit: &AppLimitRow, used_day: u64, used_month: u64) -> (QuotaUsage, QuotaUsage) {
    let day = today();
    let daily = QuotaUsage {
        quota_bytes: limit.daily_quota_bytes,
        used_bytes: used_day,
        unblocked: limit.unblocked_day.as_deref() == Some(day.as_str()),
    };
    let monthly = QuotaUsage {
        quota_bytes: limit.monthly_quota_bytes,
        used_bytes: used_month,
        unblocked: limit.unblocked_month.as_deref() == Some(&day[..7]),
    };
    (daily, monthly)
}

fn notify(app: &AppHandle, state: &AppState, limit: &str, label: &str, level: u8, period_key: &str) {
    let key = format!("app|{limit}|{label}|{level}|{period_key}");
    if !state.live.lock().unwrap().alerts_sent.insert(key) {
        return;
    }
    let body = if level >= 100 {
        format!("{limit} : forfait du {label} atteint, application coupée du réseau.")
    } else {
        format!("{limit} : {level} % du forfait du {label} consommés.")
    };
    let _ = app.notification().builder().title("LanPulse").body(body).show();
}

/// FR — Recalcule le plan de limites et l'état affiché.
/// EN — Recomputes the limits plan and the displayed state.
pub fn enforce(app: &AppHandle, state: &AppState) {
    let limits = state.db.lock().unwrap().app_limits().unwrap_or_default();
    let active: Vec<&AppLimitRow> = limits.iter().filter(|limit| limit.enabled).take(MAX_RULES).collect();
    if active.is_empty() {
        state.limit_states.lock().unwrap().clear();
        state.agent.set_plan(EnforcementPlan::default());
        return;
    }

    let mut pids_by_application: HashMap<String, Vec<u32>> = HashMap::new();
    {
        let table = state.processes.lock().unwrap();
        for pid in table.running.keys() {
            if let Some(application) = table.application(*pid) {
                pids_by_application.entry(application.to_string()).or_default().push(*pid);
            }
        }
    }
    let covered_ports = state.agent.status.lock().unwrap().covered_ports.clone();
    // L'agent actuel cherche lui-même les ports : les relire ici ne servirait qu'à un ancien agent.
    let ports = if covered_ports.is_some() { HashMap::new() } else { ports_by_pid() };
    let day = today();

    let mut rules = Vec::with_capacity(active.len());
    let mut states = HashMap::with_capacity(active.len());
    for (index, limit) in active.iter().enumerate() {
        let (used_day, used_month) = state.db.lock().unwrap().app_quota_usage(&limit.app);
        let (daily, monthly) = quota_usages(limit, used_day, used_month);
        let blocked_by = blocking_period(daily, monthly);
        if let Some(level) = daily.alert_level() {
            notify(app, state, &limit.app, "jour", level, &day);
        }
        if let Some(level) = monthly.alert_level() {
            notify(app, state, &limit.app, "mois", level, &day[..7]);
        }

        let mut tcp_ports = BTreeSet::new();
        let mut udp_ports = BTreeSet::new();
        let pids = pids_by_application.get(&limit.app).map_or(&[][..], Vec::as_slice);
        for sets in pids.iter().filter_map(|pid| ports.get(pid)) {
            tcp_ports.extend(sets.tcp.iter().copied());
            udp_ports.extend(sets.udp.iter().copied());
        }
        // Le port 0 n'identifie aucune connexion : l'agent le refuserait.
        tcp_ports.remove(&0);
        udp_ports.remove(&0);
        let visible_ports = tcp_ports.len() + udp_ports.len();
        let connection_ports = covered_ports.as_ref().and_then(|ports| ports.get(&(index as u32))).copied();
        let mut rule_pids = pids.to_vec();
        rule_pids.sort_unstable();
        rule_pids.truncate(MAX_PIDS_PER_RULE);
        states.insert(
            limit.app.clone(),
            LimitLive {
                blocked_by,
                used_day,
                used_month,
                process_count: pids.len(),
                connection_ports: connection_ports.unwrap_or(visible_ports),
            },
        );
        rules.push(LimitRule {
            id: index as u32,
            down_bytes_per_sec: limit.down_bytes_per_sec,
            up_bytes_per_sec: limit.up_bytes_per_sec,
            blocked: blocked_by.is_some(),
            tcp_ports: tcp_ports.into_iter().collect(),
            udp_ports: udp_ports.into_iter().collect(),
            pids: rule_pids,
        });
    }
    *state.limit_states.lock().unwrap() = states;
    state.agent.set_plan(EnforcementPlan { rules });
}
