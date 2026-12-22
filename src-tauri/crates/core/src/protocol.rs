//! FR — Échanges entre l'application et l'agent système : une requête JSON par ligne,
//!      une réponse par ligne. Tout message reçu par l'agent est validé avant usage.
//! EN — Exchanges between the application and the system agent: one JSON request per
//!      line, one reply per line. The agent validates every message before using it.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

/// FR — Version du protocole, comparée à chaque échange.
/// EN — Protocol version, compared on every exchange.
pub const PROTOCOL_VERSION: u32 = 1;
/// FR — Taille maximale d'une ligne : au-delà, la connexion est fermée.
/// EN — Maximum line size: the connection is closed beyond it.
pub const MAX_LINE_BYTES: u64 = 1024 * 1024;
/// FR — Nombre maximal d'applications limitées en même temps.
/// EN — Maximum number of applications limited at the same time.
pub const MAX_RULES: usize = 64;
/// FR — Nombre maximal de ports locaux par règle.
/// EN — Maximum number of local ports per rule.
pub const MAX_PORTS_PER_RULE: usize = 4096;
/// FR — Nombre maximal de processus par règle.
/// EN — Maximum number of processes per rule.
pub const MAX_PIDS_PER_RULE: usize = 4096;
/// FR — Débit maximal accepté par règle (100 Gio/s).
/// EN — Maximum rate accepted per rule (100 GiB/s).
pub const MAX_RATE_BYTES_PER_SEC: u64 = 100 * 1024 * 1024 * 1024;
/// FR — Sans échange pendant ce délai, l'agent retire les limites (les ports deviennent périmés).
/// EN — Without any exchange for this long, the agent drops the limits (ports become stale).
pub const PLAN_TTL_SECS: u64 = 15;

/// FR — Nom du trafic dont le processus n'a pas pu être identifié (PID 0).
/// EN — Name of the traffic whose process could not be identified (PID 0).
pub const UNATTRIBUTED_NAME: &str = "Système / non identifié";

/// FR — Chemin du socket local de l'agent (macOS, Linux).
/// EN — Local socket path of the agent (macOS, Linux).
pub const UNIX_SOCKET_PATH: &str = "/var/run/lanpulse-agent.sock";
/// FR — Nom du tube nommé de l'agent (Windows).
/// EN — Named pipe of the agent (Windows).
pub const WINDOWS_PIPE_NAME: &str = r"\\.\pipe\lanpulse-agent";

/// FR — Ports locaux ouverts par un processus.
/// EN — Local ports opened by one process.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProcessPorts {
    pub tcp: BTreeSet<u16>,
    pub udp: BTreeSet<u16>,
}

/// FR — Limites communes à tous les processus d'une application. `pids` les désigne : l'agent
///      cherche lui-même leurs ports, car l'application ne voit pas ceux des autres comptes.
///      Les ports transmis servent aux agents plus anciens, qui ignorent `pids`.
/// EN — Limits shared by all the processes of an application. `pids` lists them: the agent
///      looks up their ports itself, since the application cannot see those of other accounts.
///      The ports sent along serve older agents, which ignore `pids`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LimitRule {
    pub id: u32,
    pub down_bytes_per_sec: Option<u64>,
    pub up_bytes_per_sec: Option<u64>,
    pub blocked: bool,
    pub tcp_ports: Vec<u16>,
    pub udp_ports: Vec<u16>,
    #[serde(default)]
    pub pids: Vec<u32>,
}

impl LimitRule {
    /// FR — Vrai si la règle bloque ou limite un débit.
    /// EN — True when the rule blocks or limits a rate.
    pub fn has_limit(&self) -> bool {
        self.blocked || self.down_bytes_per_sec.is_some() || self.up_bytes_per_sec.is_some()
    }

    /// FR — Vrai si la règle n'a aucun effet (aucun port, ou ni blocage ni débit).
    /// EN — True when the rule has no effect (no port, or neither block nor rate).
    pub fn is_idle(&self) -> bool {
        let no_ports = self.tcp_ports.is_empty() && self.udp_ports.is_empty();
        no_ports || !self.has_limit()
    }

    /// FR — Règle équivalente portant sur les ports de tous ses processus, ajoutés à ceux déjà transmis.
    /// EN — Equivalent rule covering the ports of all its processes, added to those already sent.
    fn with_process_ports(&self, ports: &HashMap<u32, ProcessPorts>) -> Self {
        let mut tcp: BTreeSet<u16> = self.tcp_ports.iter().copied().collect();
        let mut udp: BTreeSet<u16> = self.udp_ports.iter().copied().collect();
        for process in self.pids.iter().filter_map(|pid| ports.get(pid)) {
            tcp.extend(&process.tcp);
            udp.extend(&process.udp);
        }
        tcp.remove(&0);
        udp.remove(&0);
        Self { tcp_ports: tcp.into_iter().collect(), udp_ports: udp.into_iter().collect(), pids: Vec::new(), ..self.clone() }
    }

    /// FR — Vrai si `other` est la même limite et couvre déjà tous les ports de celle-ci.
    /// EN — True when `other` is the same limit and already covers every port of this one.
    fn is_covered_by(&self, other: &Self) -> bool {
        self.id == other.id
            && self.blocked == other.blocked
            && self.down_bytes_per_sec == other.down_bytes_per_sec
            && self.up_bytes_per_sec == other.up_bytes_per_sec
            && self.tcp_ports.iter().all(|port| other.tcp_ports.contains(port))
            && self.udp_ports.iter().all(|port| other.udp_ports.contains(port))
    }
}

/// FR — État voulu complet : il remplace intégralement le précédent.
/// EN — Full desired state: it entirely replaces the previous one.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EnforcementPlan {
    pub rules: Vec<LimitRule>,
}

impl EnforcementPlan {
    /// FR — Processus dont l'agent doit chercher les ports.
    /// EN — Processes whose ports the agent must look up.
    pub fn limited_pids(&self) -> BTreeSet<u32> {
        self.rules.iter().filter(|rule| rule.has_limit()).flat_map(|rule| rule.pids.iter().copied()).collect()
    }

    /// FR — Plan prêt à appliquer : chaque règle porte sur les ports de tous ses processus.
    /// EN — Plan ready to enforce: each rule covers the ports of all its processes.
    pub fn with_process_ports(&self, ports: &HashMap<u32, ProcessPorts>) -> Self {
        Self { rules: self.rules.iter().map(|rule| rule.with_process_ports(ports)).collect() }
    }

    /// FR — Vrai si ce plan ne fait que fermer des ports de `other` : l'appliquer peut attendre.
    /// EN — True when this plan only closes ports of `other`: enforcing it can wait.
    pub fn only_closes_ports_of(&self, other: &Self) -> bool {
        self.rules.len() == other.rules.len() && self.rules.iter().zip(&other.rules).all(|(new, old)| new.is_covered_by(old))
    }

    /// FR — Refuse tout plan hors bornes : l'agent s'exécute avec les droits administrateur.
    /// EN — Rejects any out-of-bounds plan: the agent runs with administrator rights.
    pub fn validate(&self) -> Result<(), String> {
        if self.rules.len() > MAX_RULES {
            return Err("too many rules".into());
        }
        let mut ids: Vec<u32> = self.rules.iter().map(|r| r.id).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() != self.rules.len() {
            return Err("duplicate rule id".into());
        }
        for rule in &self.rules {
            if rule.id as usize >= MAX_RULES {
                return Err("rule id out of range".into());
            }
            if rule.tcp_ports.len() > MAX_PORTS_PER_RULE || rule.udp_ports.len() > MAX_PORTS_PER_RULE {
                return Err("too many ports".into());
            }
            if rule.pids.len() > MAX_PIDS_PER_RULE {
                return Err("too many processes".into());
            }
            if rule.tcp_ports.contains(&0) || rule.udp_ports.contains(&0) {
                return Err("invalid port".into());
            }
            for rate in [rule.down_bytes_per_sec, rule.up_bytes_per_sec].into_iter().flatten() {
                if rate == 0 || rate > MAX_RATE_BYTES_PER_SEC {
                    return Err("rate out of range".into());
                }
            }
        }
        Ok(())
    }
}

/// FR — Consommation d'un processus depuis le relevé précédent. `local_rx` et `local_tx`
///      en sont la part échangée avec le réseau local ; absents chez un ancien agent.
/// EN — Traffic of one process since the previous reading. `local_rx` and `local_tx` are
///      the part exchanged with the local network; missing from an older agent.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProcessUsage {
    pub pid: u32,
    pub name: String,
    pub rx: u64,
    pub tx: u64,
    #[serde(default)]
    pub local_rx: u64,
    #[serde(default)]
    pub local_tx: u64,
}

/// FR — Consommation d'un protocole depuis le relevé précédent.
/// EN — Traffic of one protocol since the previous reading.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProtocolUsage {
    pub name: String,
    pub rx: u64,
    pub tx: u64,
}

/// FR — Lot de mesures remis à l'application. Vide sur macOS, où `nettop` suffit sans droits.
/// EN — Batch of measurements handed to the application. Empty on macOS, where `nettop` needs no rights.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageBatch {
    pub processes: Vec<ProcessUsage>,
    pub protocols: Vec<ProtocolUsage>,
    pub capture_active: bool,
    pub capture_message: String,
}

/// FR — Requête de l'application ; `plan` est absent quand rien n'a changé.
/// EN — Application request; `plan` is absent when nothing changed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientRequest {
    pub version: u32,
    pub plan: Option<EnforcementPlan>,
}

/// FR — Nombre de ports réellement couverts par une règle.
/// EN — Number of ports actually covered by a rule.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EnforcedRule {
    pub id: u32,
    pub port_count: usize,
}

/// FR — Réponse de l'agent : état d'application du plan et mesures accumulées. `rules` est
///      absent chez un ancien agent, qui ne signale une erreur qu'à la réception d'un plan.
/// EN — Agent reply: plan enforcement state and accumulated measurements. `rules` is missing
///      from an older agent, which only reports an error when it receives a plan.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentReply {
    pub version: u32,
    pub enforcement_error: Option<String>,
    #[serde(default)]
    pub rules: Option<Vec<EnforcedRule>>,
    pub usage: UsageBatch,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: u32) -> LimitRule {
        LimitRule { id, down_bytes_per_sec: Some(1024), tcp_ports: vec![50000], ..Default::default() }
    }

    #[test]
    fn accepts_a_valid_plan() {
        assert!(EnforcementPlan { rules: vec![rule(0), rule(1)] }.validate().is_ok());
    }

    #[test]
    fn rejects_out_of_bounds_values() {
        let mut duplicate = EnforcementPlan { rules: vec![rule(0), rule(0)] };
        assert!(duplicate.validate().is_err());
        duplicate.rules.pop();
        duplicate.rules[0].down_bytes_per_sec = Some(0);
        assert!(duplicate.validate().is_err());
        duplicate.rules[0].down_bytes_per_sec = Some(MAX_RATE_BYTES_PER_SEC + 1);
        assert!(duplicate.validate().is_err());
        assert!(EnforcementPlan { rules: vec![rule(MAX_RULES as u32)] }.validate().is_err());
        let mut port_zero = rule(0);
        port_zero.udp_ports = vec![0];
        assert!(EnforcementPlan { rules: vec![port_zero] }.validate().is_err());
    }

    fn ports(tcp: &[u16], udp: &[u16]) -> ProcessPorts {
        ProcessPorts { tcp: tcp.iter().copied().collect(), udp: udp.iter().copied().collect() }
    }

    #[test]
    fn a_rule_covers_the_ports_of_every_process() {
        let limited = LimitRule { pids: vec![10, 11, 12], ..rule(0) };
        let unlimited = LimitRule { id: 1, pids: vec![99], ..Default::default() };
        let plan = EnforcementPlan { rules: vec![limited, unlimited] };
        assert_eq!(plan.limited_pids().into_iter().collect::<Vec<_>>(), vec![10, 11, 12]);

        let found = HashMap::from([(10, ports(&[50001, 0], &[])), (11, ports(&[50002], &[443])), (77, ports(&[1], &[]))]);
        let resolved = plan.with_process_ports(&found);
        assert_eq!(resolved.rules[0].tcp_ports, vec![50000, 50001, 50002]);
        assert_eq!(resolved.rules[0].udp_ports, vec![443]);
        assert!(resolved.validate().is_ok());
    }

    #[test]
    fn closing_ports_can_wait_but_a_new_port_or_limit_cannot() {
        let plan = |tcp: &[u16], down| EnforcementPlan {
            rules: vec![LimitRule { tcp_ports: tcp.to_vec(), down_bytes_per_sec: Some(down), ..Default::default() }],
        };
        assert!(plan(&[1], 10).only_closes_ports_of(&plan(&[1, 2], 10)));
        assert!(!plan(&[1, 3], 10).only_closes_ports_of(&plan(&[1, 2], 10)));
        assert!(!plan(&[1], 20).only_closes_ports_of(&plan(&[1, 2], 10)));
        assert!(!EnforcementPlan::default().only_closes_ports_of(&plan(&[1], 10)));
    }

    #[test]
    fn older_messages_are_still_read() {
        let old = r#"{"id":0,"down_bytes_per_sec":1,"up_bytes_per_sec":null,"blocked":false,"tcp_ports":[5],"udp_ports":[]}"#;
        assert!(serde_json::from_str::<LimitRule>(old).unwrap().pids.is_empty());
    }

    #[test]
    fn idle_rule_has_no_effect() {
        assert!(LimitRule { blocked: true, ..Default::default() }.is_idle());
        assert!(LimitRule { tcp_ports: vec![1], ..Default::default() }.is_idle());
        assert!(!LimitRule { tcp_ports: vec![1], blocked: true, ..Default::default() }.is_idle());
    }
}
