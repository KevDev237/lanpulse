//! Boucle principale : mesure du débit, suivi du réseau courant, écriture en
//! base, quotas, annonces aux pairs et mise à jour de l'interface.
//!
//! FR — La boucle tourne toutes les 500 ms : chaque tranche part dans la table temporaire.
//!      Les débits et l'interface suivent chaque seconde, la compilation toutes les 10 s.
//! EN — The loop runs every 500 ms: each slice goes to the staging table. Rates and the
//!      interface follow every second, compilation every 10 s.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sysinfo::Networks;
use tauri::{AppHandle, Emitter};
use tauri_plugin_notification::NotificationExt;

use crate::capture::ProcessDelta;
use crate::db::{today, AccountingMode, Bytes, SampleBatch};
use crate::peers::{self, Announce, MessageKind};
use crate::state::{now, AppState, HISTORY_LEN};
use crate::{limits, wifi};

const EMA: f64 = 0.5;
const SAMPLE_PERIOD: Duration = Duration::from_millis(500);
const TICKS_PER_SECOND: u64 = 2;
const PROCESS_REFRESH_TICKS: u64 = 2 * TICKS_PER_SECOND;
const NETWORK_CHECK_TICKS: u64 = 5 * TICKS_PER_SECOND;
/// FR — Contrôle complet du réseau même sans changement d'adresse (Wi-Fi changé sur un même
///      sous-réseau, par exemple).
/// EN — Full network check even without any address change (Wi-Fi switched on a same
///      subnet, for instance).
const NETWORK_FULL_CHECK: Duration = Duration::from_secs(60);
const ANNOUNCE_TICKS: u64 = 5 * TICKS_PER_SECOND;
const COMPACTION_TICKS: u64 = 10 * TICKS_PER_SECOND;
/// FR — Un processus terminé reste listé ce temps après sa dernière activité.
/// EN — A finished process stays listed this long after its last activity.
const FINISHED_PROCESS_KEEP_SECS: i64 = 300;

/// FR — Empreinte des adresses IPv4 des interfaces, lue sans coût supplémentaire dans les
///      compteurs déjà rafraîchis. Le contrôle complet du réseau lance `ipconfig` et parcourt
///      les interfaces du système : il n'est refait que si cette empreinte change.
/// EN — Fingerprint of the IPv4 addresses of interfaces, read at no extra cost from the
///      already refreshed counters. The full network check runs `ipconfig` and walks the system
///      interfaces: it is only redone when this fingerprint changes.
fn address_fingerprint(nets: &Networks) -> Vec<(String, std::net::IpAddr)> {
    let mut addresses: Vec<(String, std::net::IpAddr)> = nets
        .iter()
        .flat_map(|(name, data)| data.ip_networks().iter().map(move |network| (name.clone(), network.addr)))
        .filter(|(_, addr)| addr.is_ipv4() && !addr.is_loopback())
        .collect();
    addresses.sort();
    addresses
}

fn smooth(map: &mut HashMap<String, (f64, f64)>, sample: &HashMap<String, Bytes>, dt: f64) {
    for v in map.values_mut() {
        v.0 *= 1.0 - EMA;
        v.1 *= 1.0 - EMA;
    }
    for (k, b) in sample {
        let e = map.entry(k.clone()).or_insert((0.0, 0.0));
        e.0 += EMA * b.rx as f64 / dt;
        e.1 += EMA * b.tx as f64 / dt;
    }
    map.retain(|_, v| v.0 + v.1 >= 0.5);
}

/// FR — Écrit dans la table temporaire les octets en attente du réseau courant.
/// EN — Writes the pending bytes of the current network to the staging table.
fn store_samples(state: &AppState) {
    let (network_id, session_id, total, processes) = {
        let mut live = state.live.lock().unwrap();
        let Some(network) = live.network.as_ref() else { return };
        let network_id = network.id.clone();
        let session_id = live.session_id;
        (network_id, session_id, std::mem::take(&mut live.pending), std::mem::take(&mut live.pending_processes))
    };
    let batch = SampleBatch { network_id: &network_id, session_id, total, processes };
    if let Err(e) = state.db.lock().unwrap().store_samples(&batch) {
        eprintln!("[lanpulse] écriture des échantillons : {e}");
    }
}

/// FR — Compile la table temporaire dans les tables courantes.
/// EN — Compiles the staging table into the regular tables.
fn compact_samples(state: &AppState) {
    if let Err(e) = state.db.lock().unwrap().compact_samples(now()) {
        eprintln!("[lanpulse] compilation des échantillons : {e}");
    }
}

/// FR — Rend immédiatement à jour les tables courantes, avant une lecture ou un changement de réseau.
/// EN — Brings the regular tables up to date at once, before a read or a network change.
pub fn flush(state: &AppState) {
    store_samples(state);
    compact_samples(state);
}

/// FR — Rattache chaque processus mesuré à son application et cumule ses octets. Le trafic
///      d'une application exclue reste visible par application et par processus, mais il
///      est retiré du total de l'interface : il n'entre ni dans les totaux, ni dans le
///      quota du réseau, ni dans ce qui est annoncé aux autres machines.
/// EN — Maps each measured process to its application and accumulates its bytes. Traffic
///      of an excluded application stays visible per application and per process, but it
///      is removed from the interface total: it enters neither the totals, nor the network
///      quota, nor what is announced to the other machines.
fn attribute_traffic(state: &AppState, processes: HashMap<u32, ProcessDelta>, protocols: HashMap<String, Bytes>, delta: Bytes) {
    let identified: Vec<(u32, String, String, ProcessDelta)> = {
        let mut table = state.processes.lock().unwrap();
        processes
            .into_iter()
            .map(|(pid, process)| {
                let (application, label) = table.identify(pid, &process.name);
                (pid, application, label, process)
            })
            .collect()
    };
    let (excluded_bytes, any_excluded) = {
        let accounting = state.accounting.lock().unwrap();
        let mut sum = Bytes::default();
        for (_, application, _, process) in &identified {
            if accounting.get(application) == Some(&AccountingMode::Excluded) {
                sum.add(process.bytes);
            }
        }
        (sum, accounting.values().any(|mode| *mode == AccountingMode::Excluded))
    };
    let moment = now();
    let day = today();
    let mut live = state.live.lock().unwrap();
    let counted = live.exclusion.push(delta, excluded_bytes, any_excluded);
    if live.local_day != day {
        live.local_day = day;
        live.local_shares.clear();
    }
    let online = live.network.is_some();
    if online {
        live.pending.add(counted);
    }
    live.second_total.add(counted);
    for (pid, application, label, process) in identified {
        let bytes = process.bytes;
        if online {
            live.pending_processes.entry((application.clone(), label.clone())).or_default().add(bytes);
        }
        let share = live.local_shares.entry(application.clone()).or_default();
        share.total += bytes.total();
        share.local += process.local.total();
        live.second_apps.entry(application.clone()).or_default().add(bytes);
        live.second_processes.entry(pid).or_default().add(bytes);
        let activity = live.process_activity.entry(pid).or_default();
        activity.name = label;
        activity.app = application;
        activity.bytes.add(bytes);
        activity.local.add(process.local);
        activity.last_active = moment;
    }
    for (protocol, bytes) in protocols {
        live.second_protos.entry(protocol).or_default().add(bytes);
    }
}

/// FR — Calcule les débits de la seconde écoulée et met à jour l'historique.
/// EN — Computes the rates of the elapsed second and updates the history.
fn update_rates(state: &AppState, seconds: f64) {
    let mut guard = state.live.lock().unwrap();
    let live = &mut *guard;
    let total = std::mem::take(&mut live.second_total);
    live.rate_rx = total.rx as f64 / seconds;
    live.rate_tx = total.tx as f64 / seconds;
    let point = (now(), live.rate_rx, live.rate_tx);
    live.history.push_back(point);
    while live.history.len() > HISTORY_LEN {
        live.history.pop_front();
    }
    let applications = std::mem::take(&mut live.second_apps);
    let protocols = std::mem::take(&mut live.second_protos);
    smooth(&mut live.app_rates, &applications, seconds);
    smooth(&mut live.proto_rates, &protocols, seconds);

    let per_process = std::mem::take(&mut live.second_processes);
    let oldest_kept = now() - FINISHED_PROCESS_KEEP_SECS;
    live.process_activity.retain(|pid, activity| {
        let sample = per_process.get(pid).copied().unwrap_or_default();
        activity.rate_rx = activity.rate_rx * (1.0 - EMA) + EMA * sample.rx as f64 / seconds;
        activity.rate_tx = activity.rate_tx * (1.0 - EMA) + EMA * sample.tx as f64 / seconds;
        activity.last_active >= oldest_kept
    });
}

/// FR — Suit le réseau courant. Le réseau détecté est rattaché à un réseau connu par la base ;
///      s'il vient d'absorber le réseau courant, la session continue. Retourne vrai si le
///      réseau a changé.
/// EN — Follows the current network. The detected network is mapped to a known network by the
///      database; when it just absorbed the current network, the session goes on. Returns true
///      when the network changed.
fn update_network(state: &AppState) -> bool {
    let t = now();
    let mut detected = wifi::detect();
    let mut merged = Vec::new();
    if let Some(n) = detected.as_mut() {
        match state.db.lock().unwrap().resolve_network(n, t) {
            Ok(ids) => merged = ids,
            Err(e) => eprintln!("[lanpulse] enregistrement du réseau : {e}"),
        }
    }
    let current_id = state.live.lock().unwrap().network.as_ref().map(|n| n.id.clone());
    match (&detected, current_id) {
        (Some(n), Some(old)) if n.id == old || merged.contains(&old) => {
            state.live.lock().unwrap().network = Some(n.clone());
            false
        }
        _ => {
            // Fin de la session précédente
            flush(state);
            let old_sid = state.live.lock().unwrap().session_id.take();
            if let Some(sid) = old_sid {
                let _ = state.db.lock().unwrap().close_session(sid, t);
            }
            let mut sid = None;
            if let Some(n) = &detected {
                sid = state.db.lock().unwrap().open_session(&n.id, t).ok();
            }
            let mut l = state.live.lock().unwrap();
            l.network = detected;
            l.session_id = sid;
            l.app_rates.clear();
            l.proto_rates.clear();
            true
        }
    }
}

fn check_quotas(app: &AppHandle, state: &AppState) {
    let Some((id, name)) = state
        .live
        .lock()
        .unwrap()
        .network
        .as_ref()
        .map(|n| (n.id.clone(), n.name.clone()))
    else {
        return;
    };
    let (daily, monthly) = state.db.lock().unwrap().quotas(&id);
    let totals = state.current_totals();
    let day = today();
    let checks = [
        ("jour", daily, totals.day.rx + totals.day.tx, day.clone()),
        ("mois", monthly, totals.month.rx + totals.month.tx, day[..7].to_string()),
    ];
    for (label, quota, used, key_date) in checks {
        let Some(q) = quota else { continue };
        let limit = q * 1024 * 1024;
        for (pct, tag) in [(80u64, "80"), (100u64, "100")] {
            if used * 100 >= limit * pct {
                let key = format!("{id}|{label}|{tag}|{key_date}");
                let mut l = state.live.lock().unwrap();
                if l.alerts_sent.insert(key) {
                    drop(l);
                    let body = if pct >= 100 {
                        format!("Quota du {label} atteint sur « {name} » ({q} Mo).")
                    } else {
                        format!("80 % du quota du {label} consommés sur « {name} » ({q} Mo).")
                    };
                    let _ = app.notification().builder().title("LanPulse").body(body).show();
                }
            }
        }
    }
}

/// FR — Prévient une fois par jour et par application qu'un logiciel échange surtout avec
///      le réseau local : ces transferts gonflent la consommation comptée.
/// EN — Warns once a day per application that a program mostly exchanges with the local
///      network: those transfers inflate the counted usage.
fn notify_local_transfers(app: &AppHandle, state: &AppState) {
    let day = today();
    for notice in state.local_notices() {
        let key = format!("local|{}|{day}", notice.app);
        if !state.live.lock().unwrap().alerts_sent.insert(key) {
            continue;
        }
        let body = format!(
            "« {} » échange surtout avec le réseau local. Ces transferts ne passent pas par Internet et faussent la consommation : vous pouvez l'exclure des totaux dans LanPulse.",
            notice.app
        );
        let _ = app.notification().builder().title("Transfert sur le réseau local").body(body).show();
    }
}

fn sharing(state: &AppState) -> bool {
    state.sharing.load(std::sync::atomic::Ordering::SeqCst)
}

/// FR — Envoie le message du moment : présence tant que personne n'a répondu, annonce quand
///      une autre machine partage, rien sinon. Partage désactivé : rien.
/// EN — Sends the message of the moment: presence while nobody answered, announcement when
///      another machine shares, nothing otherwise. Sharing disabled: nothing.
fn share(state: &AppState) {
    if !sharing(state) || state.live.lock().unwrap().network.is_none() {
        return;
    }
    let kind = state.discovery.lock().unwrap().next_message(now());
    if let Some((message, subnet)) = kind.and_then(|kind| message(state, kind, false)) {
        if let Some(sock) = state.sockets.first() {
            peers::send(sock, &message, subnet.as_deref());
        }
    }
}

/// FR — Prévient les autres machines que le partage s'arrête : elles oublient celle-ci.
///      Rien ne part si aucune autre machine ne partageait.
/// EN — Tells the other machines that sharing stops: they forget this one. Nothing leaves
///      when no other machine was sharing.
pub fn withdraw(state: &AppState) {
    let active = std::mem::take(&mut *state.discovery.lock().unwrap()).is_active(now());
    if let (true, Some(sock), Some((message, subnet))) = (active, state.sockets.first(), message(state, MessageKind::Announce, true)) {
        peers::send(sock, &message, subnet.as_deref());
    }
}

/// FR — Message de cette machine et adresse de diffusion du sous-réseau ; `None` hors réseau.
/// EN — Message of this machine and subnet broadcast address; `None` when offline.
fn message(state: &AppState, kind: MessageKind, withdrawn: bool) -> Option<(Announce, Option<String>)> {
    let (net, rx, tx) = {
        let l = state.live.lock().unwrap();
        (l.network.clone(), l.rate_rx, l.rate_tx)
    };
    let net = net?;
    let a = Announce {
        app: peers::APP_TAG.into(),
        v: 1,
        device_id: state.device_id.clone(),
        device_name: state.device_name.lock().unwrap().clone(),
        os: state.os.clone(),
        network_id: net.link_id.clone(),
        network_name: net.name.clone(),
        rate_rx: rx,
        rate_tx: tx,
        totals: if withdrawn { Default::default() } else { state.current_totals() },
        ts: now(),
        withdrawn,
        kind,
    };
    Some((a, net.broadcast_ipv4))
}

/// FR — Traite un message reçu. Le même message arrive sur chaque port ouvert : seul le premier
///      compte. Un message de présence reçoit une réponse si cette machine partage.
/// EN — Handles a received message. The same message arrives on each open port: only the first
///      one counts. A presence message gets an answer when this machine shares.
fn receive(state: &AppState, payload: &[u8], from: std::net::SocketAddr) {
    let Some(a) = peers::parse(payload) else { return };
    if a.device_id == state.device_id {
        return;
    }
    let t = now();
    {
        let mut peers = state.peers.lock().unwrap();
        let repeated = peers
            .get(&a.device_id)
            .is_some_and(|p| p.announce.ts == a.ts && p.announce.kind == a.kind && p.announce.withdrawn == a.withdrawn);
        if repeated {
            return;
        }
        if a.withdrawn {
            peers.remove(&a.device_id);
        } else {
            peers.insert(a.device_id.clone(), crate::state::PeerLive { announce: a.clone(), last_seen: t, ip: from.ip().to_string() });
        }
    }
    if a.withdrawn {
        let _ = state.db.lock().unwrap().forget_peer(&a.device_id);
        return;
    }
    state.discovery.lock().unwrap().heard(t);
    if a.kind == MessageKind::Hello && sharing(state) {
        if let (Some(sock), Some((answer, _))) = (state.sockets.first(), message(state, MessageKind::Reply, false)) {
            peers::reply(sock, &answer, from);
        }
    }
    let row = crate::db::PeerRow {
        device_id: a.device_id.clone(),
        device_name: a.device_name.clone(),
        os: a.os.clone(),
        network_id: a.network_id.clone(),
        last_seen: t,
        payload: serde_json::to_string(&a).unwrap_or_default(),
    };
    let _ = state.db.lock().unwrap().save_peer(&row);
}

/// FR — Un fil d'écoute par port ouvert ; il dort tant qu'aucun message n'arrive.
/// EN — One listening thread per open port; it sleeps until a message arrives.
pub fn spawn_receivers(state: Arc<AppState>) {
    for (index, sock) in state.sockets.iter().enumerate() {
        let Ok(sock) = sock.try_clone() else { continue };
        let state = Arc::clone(&state);
        std::thread::Builder::new()
            .name(format!("pairs-{index}"))
            .spawn(move || {
                let mut buf = vec![0u8; 8192];
                loop {
                    match sock.recv_from(&mut buf) {
                        Ok((n, from)) => receive(&state, &buf[..n], from),
                        // Windows signale ainsi un port injoignable après un envoi : on ignore.
                        Err(_) => std::thread::sleep(Duration::from_millis(200)),
                    }
                }
            })
            .expect("thread pairs");
    }
}

pub fn spawn(app: AppHandle, state: Arc<AppState>) {
    std::thread::Builder::new()
        .name("moniteur".into())
        .spawn(move || {
            let mut nets = Networks::new_with_refreshed_list();
            let mut last = Instant::now();
            let mut tick: u64 = 0;

            update_network(&state);
            state.discovery.lock().unwrap().restart(now());
            nets.refresh(true);
            let mut previous_tick = Instant::now();
            let mut known_addresses = address_fingerprint(&nets);
            let mut full_check_at = Instant::now();
            let mut woke_up = false;

            loop {
                std::thread::sleep(SAMPLE_PERIOD);
                tick += 1;
                // Sortie de veille : les autres machines ont pu partir ou arriver entre-temps.
                if previous_tick.elapsed() > Duration::from_secs(30) {
                    state.discovery.lock().unwrap().restart(now());
                    woke_up = true;
                }
                previous_tick = Instant::now();

                let check_network = tick % NETWORK_CHECK_TICKS == 0 && {
                    let addresses = address_fingerprint(&nets);
                    let changed = addresses != known_addresses;
                    known_addresses = addresses;
                    changed || woke_up || full_check_at.elapsed() >= NETWORK_FULL_CHECK
                };
                if check_network {
                    full_check_at = Instant::now();
                    woke_up = false;
                }
                if check_network && update_network(&state) {
                    state.discovery.lock().unwrap().restart(now());
                    state.capture.refresh_interface();
                    nets.refresh(true);
                    let _ = app.emit("network-changed", ());
                    continue;
                }
                // Avec une limite active, chaque seconde : un nouveau processus lui échapperait sinon.
                let limited = tick % TICKS_PER_SECOND == 0 && !state.limit_states.lock().unwrap().is_empty();
                if tick % PROCESS_REFRESH_TICKS == 0 || limited {
                    state.processes.lock().unwrap().refresh();
                }

                // --- Débit de l'interface par défaut ---
                nets.refresh(true);
                let iface = state.live.lock().unwrap().network.as_ref().map(|n| n.interface.clone());
                let mut delta = Bytes::default();
                if let Some(name) = iface.as_deref() {
                    if let Some((_, data)) = nets.iter().find(|(n, _)| n.as_str() == name) {
                        delta = Bytes { rx: data.received(), tx: data.transmitted() };
                    }
                }

                // --- Trafic par processus, puis tranche de 500 ms en table temporaire ---
                let (processes, protocols) = state.capture.drain();
                attribute_traffic(&state, processes, protocols, delta);
                store_samples(&state);

                if tick % COMPACTION_TICKS == 0 {
                    compact_samples(&state);
                    check_quotas(&app, &state);
                    notify_local_transfers(&app, &state);
                }
                if tick % ANNOUNCE_TICKS == 2 {
                    share(&state);
                }
                if tick % TICKS_PER_SECOND == 0 {
                    update_rates(&state, last.elapsed().as_secs_f64().max(0.2));
                    last = Instant::now();
                    limits::enforce(&app, &state);
                    let snap = state.snapshot();
                    crate::tray::update(&app, &snap);
                    let _ = app.emit("tick", &snap);
                }
            }
        })
        .expect("thread moniteur");
}
