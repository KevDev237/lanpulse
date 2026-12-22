//! FR — Cœur de l'agent : traite les échanges et retire les limites dès que l'application
//!      disparaît, car ses ports deviendraient périmés et viseraient d'autres programmes.
//! EN — Agent core: handles exchanges and drops the limits as soon as the application
//!      goes away, since its ports would become stale and hit other programs.

use lanpulse_core::protocol::{
    AgentReply, ClientRequest, EnforcedRule, EnforcementPlan, MAX_LINE_BYTES, PLAN_TTL_SECS, PROTOCOL_VERSION,
};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::platform::Enforcer;
use crate::ports::process_ports;
use crate::usage::UsageCollector;

/// FR — Recherche des ports des applications limitées : une connexion ouverte entre deux
///      passages échappe à la limite pendant ce temps. Linux et Windows relisent toute la
///      table des sockets, d'où un rythme plus lent.
/// EN — Port lookup of limited applications: a connection opened between two passes escapes
///      the limit for that long. Linux and Windows read the whole socket table, hence a
///      slower pace.
const PORT_WATCH_PERIOD: Duration = Duration::from_millis(if cfg!(target_os = "macos") { 250 } else { 500 });
/// FR — Délai avant de retirer des ports fermés, ou de retenter après un échec.
/// EN — Delay before removing closed ports, or before retrying after a failure.
const LAZY_PERIOD: Duration = Duration::from_secs(2);

/// FR — Plan demandé par l'application et plan réellement appliqué.
/// EN — Plan requested by the application and plan actually enforced.
struct Enforcement {
    enforcer: Enforcer,
    wanted: EnforcementPlan,
    applied: EnforcementPlan,
    applied_at: Instant,
    error: Option<String>,
}

impl Enforcement {
    /// FR — Aligne les règles du système sur les ports actuels de tous les processus limités.
    /// EN — Aligns the system rules with the current ports of every limited process.
    fn reconcile(&mut self) {
        let resolved = self.wanted.with_process_ports(&process_ports(&self.wanted.limited_pids()));
        let recent = self.applied_at.elapsed() < LAZY_PERIOD;
        let unchanged = resolved == self.applied;
        if unchanged && (self.error.is_none() || recent) {
            return;
        }
        if recent && self.error.is_none() && resolved.only_closes_ports_of(&self.applied) {
            return;
        }
        self.error = resolved.validate().and_then(|()| self.enforcer.apply(&resolved)).err();
        self.applied = resolved;
        self.applied_at = Instant::now();
    }

    fn clear(&mut self) {
        self.enforcer.clear();
        self.wanted = EnforcementPlan::default();
        self.applied = EnforcementPlan::default();
        self.error = None;
    }
}

/// FR — État de l'agent partagé entre le serveur et sa surveillance.
/// EN — Agent state shared between the server and its watchdog.
pub struct AgentCore {
    enforcement: Mutex<Enforcement>,
    pub usage: Arc<UsageCollector>,
    last_exchange: Mutex<Instant>,
}

impl AgentCore {
    /// FR — Crée l'agent et retire les règles laissées par un arrêt brutal.
    /// EN — Creates the agent and removes rules left by an abrupt stop.
    pub fn new(usage: Arc<UsageCollector>) -> Arc<Self> {
        let mut enforcer = Enforcer::new();
        enforcer.clear();
        Arc::new(Self {
            enforcement: Mutex::new(Enforcement {
                enforcer,
                wanted: EnforcementPlan::default(),
                applied: EnforcementPlan::default(),
                applied_at: Instant::now(),
                error: None,
            }),
            usage,
            last_exchange: Mutex::new(Instant::now()),
        })
    }

    /// FR — Adopte un plan valide et l'applique aussitôt ; un plan refusé laisse le précédent en place.
    /// EN — Adopts a valid plan and enforces it at once; a rejected plan leaves the previous one in place.
    fn adopt(&self, plan: EnforcementPlan) -> Result<(), String> {
        plan.validate()?;
        let mut enforcement = self.enforcement.lock().unwrap();
        enforcement.wanted = plan;
        enforcement.reconcile();
        Ok(())
    }

    /// FR — Retire toutes les limites.
    /// EN — Removes every limit.
    pub fn clear(&self) {
        self.enforcement.lock().unwrap().clear();
    }

    fn exchange(&self, line: &str) -> AgentReply {
        *self.last_exchange.lock().unwrap() = Instant::now();
        let mut reply = AgentReply { version: PROTOCOL_VERSION, ..Default::default() };
        match serde_json::from_str::<ClientRequest>(line) {
            Err(_) => reply.enforcement_error = Some("invalid request".into()),
            Ok(request) if request.version != PROTOCOL_VERSION => {
                reply.enforcement_error = Some("protocol version mismatch".into());
            }
            Ok(request) => {
                let rejected = request.plan.and_then(|plan| self.adopt(plan).err());
                let enforcement = self.enforcement.lock().unwrap();
                reply.enforcement_error = rejected.or_else(|| enforcement.error.clone());
                reply.rules = Some(
                    enforcement
                        .applied
                        .rules
                        .iter()
                        .map(|rule| EnforcedRule { id: rule.id, port_count: rule.tcp_ports.len() + rule.udp_ports.len() })
                        .collect(),
                );
            }
        }
        reply.usage = self.usage.take();
        reply
    }

    /// FR — Surveille l'application : sans échange récent, les limites sont retirées.
    /// EN — Watches the application: without a recent exchange, limits are removed.
    pub fn spawn_watchdog(self: &Arc<Self>) {
        let core = Arc::clone(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let stale = core.last_exchange.lock().unwrap().elapsed() > Duration::from_secs(PLAN_TTL_SECS);
            if stale && !core.enforcement.lock().unwrap().wanted.rules.is_empty() {
                core.clear();
            }
        });
    }

    /// FR — Suit les connexions des applications limitées, entre deux plans reçus.
    /// EN — Follows the connections of limited applications, between two received plans.
    pub fn spawn_port_watch(self: &Arc<Self>) {
        let core = Arc::clone(self);
        std::thread::spawn(move || loop {
            std::thread::sleep(PORT_WATCH_PERIOD);
            let mut enforcement = core.enforcement.lock().unwrap();
            if enforcement.wanted.rules.iter().any(|rule| rule.has_limit()) {
                enforcement.reconcile();
            }
        });
    }

    /// FR — Sert une connexion : une ligne reçue, une ligne répondue, jusqu'à sa fermeture.
    /// EN — Serves one connection: one line received, one line answered, until it closes.
    pub fn serve_connection<R: Read, W: Write>(&self, reader: R, mut writer: W) {
        let mut reader = BufReader::new(reader);
        loop {
            let mut line = String::new();
            let mut limited = (&mut reader).take(MAX_LINE_BYTES + 1);
            match limited.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) if !line.ends_with('\n') => break,
                Ok(_) => {}
            }
            let Ok(mut reply) = serde_json::to_vec(&self.exchange(line.trim_end())) else { break };
            reply.push(b'\n');
            if writer.write_all(&reply).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
        self.clear();
    }
}
