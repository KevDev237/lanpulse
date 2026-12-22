//! FR — Génère les règles réseau à partir d'un plan déjà validé. Seuls des nombres
//!      entrent dans le texte produit, jamais un nom d'application.
//! EN — Generates network rules from an already validated plan. Only numbers enter
//!      the produced text, never an application name.

use crate::protocol::{EnforcementPlan, LimitRule};

/// FR — Ancre pf de LanPulse : `com.apple/*` existe déjà dans le `/etc/pf.conf` d'origine.
/// EN — LanPulse pf anchor: `com.apple/*` already exists in the stock `/etc/pf.conf`.
pub const PF_ANCHOR: &str = "com.apple/lanpulse";
/// FR — Premier numéro de tuyau dummynet réservé à LanPulse.
/// EN — First dummynet pipe number reserved for LanPulse.
pub const PIPE_BASE: u32 = 41000;
/// FR — Table nftables de LanPulse.
/// EN — LanPulse nftables table.
pub const NFT_TABLE: &str = "lanpulse";

/// FR — Numéro du tuyau de réception d'une règle.
/// EN — Download pipe number of a rule.
pub fn down_pipe(rule_id: u32) -> u32 {
    PIPE_BASE + rule_id * 2
}

/// FR — Numéro du tuyau d'envoi d'une règle.
/// EN — Upload pipe number of a rule.
pub fn up_pipe(rule_id: u32) -> u32 {
    PIPE_BASE + rule_id * 2 + 1
}

/// FR — Rafale nftables : un dixième de seconde de débit. Chaque nouveau port recrée la table et
///      rend la rafale disponible : plus grande, elle ferait dépasser la limite.
/// EN — nftables burst: a tenth of a second of rate. Each new port recreates the table and makes
///      the burst available again: a larger one would exceed the limit.
fn nft_burst(rate: u64) -> u64 {
    (rate / 10).max(16384)
}

fn port_list(ports: &[u16]) -> String {
    let mut sorted = ports.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")
}

fn protocols(rule: &LimitRule) -> [(&'static str, String); 2] {
    [("tcp", port_list(&rule.tcp_ports)), ("udp", port_list(&rule.udp_ports))]
}

/// FR — Contenu de l'ancre pf : blocage ou passage par un tuyau dummynet, boucle locale exclue.
///      Sur macOS, une règle dummynet sans `quick` est chargée mais ignorée (mesuré : aucune limite).
/// EN — pf anchor content: block or dummynet pipe, loopback excluded.
///      On macOS, a dummynet rule without `quick` is loaded but ignored (measured: no limit).
pub fn pf_rules(plan: &EnforcementPlan) -> String {
    let mut text = String::new();
    for rule in plan.rules.iter().filter(|rule| !rule.is_idle()) {
        for (proto, ports) in protocols(rule) {
            if ports.is_empty() {
                continue;
            }
            if rule.blocked {
                text.push_str(&format!("block drop in quick on ! lo0 proto {proto} from any to any port {{ {ports} }}\n"));
                text.push_str(&format!("block drop out quick on ! lo0 proto {proto} from any port {{ {ports} }} to any\n"));
                continue;
            }
            if rule.down_bytes_per_sec.is_some() {
                let pipe = down_pipe(rule.id);
                text.push_str(&format!("dummynet in quick on ! lo0 proto {proto} from any to any port {{ {ports} }} pipe {pipe}\n"));
            }
            if rule.up_bytes_per_sec.is_some() {
                let pipe = up_pipe(rule.id);
                text.push_str(&format!("dummynet out quick on ! lo0 proto {proto} from any port {{ {ports} }} to any pipe {pipe}\n"));
            }
        }
    }
    text
}

/// FR — Tuyaux dummynet à configurer : (numéro, débit en bits/s).
/// EN — Dummynet pipes to configure: (number, rate in bits/s).
pub fn dummynet_pipes(plan: &EnforcementPlan) -> Vec<(u32, u64)> {
    let mut pipes = Vec::new();
    for rule in plan.rules.iter().filter(|rule| !rule.is_idle() && !rule.blocked) {
        if let Some(rate) = rule.down_bytes_per_sec {
            pipes.push((down_pipe(rule.id), rate.saturating_mul(8)));
        }
        if let Some(rate) = rule.up_bytes_per_sec {
            pipes.push((up_pipe(rule.id), rate.saturating_mul(8)));
        }
    }
    pipes
}

fn nft_rate_rule(rule: &LimitRule, chain_port: &str, limit_name: &str, enabled: bool, chain: &mut String) {
    for (proto, ports) in protocols(rule) {
        if ports.is_empty() {
            continue;
        }
        if rule.blocked {
            chain.push_str(&format!("    {proto} {chain_port} {{ {ports} }} drop\n"));
        } else if enabled {
            chain.push_str(&format!("    {proto} {chain_port} {{ {ports} }} limit name \"{limit_name}\" drop\n"));
        }
    }
}

/// FR — Script `nft -f -` remplaçant atomiquement la table LanPulse. Les limites partagées
///      comptent TCP et UDP ensemble ; le dépassement est abandonné et TCP s'adapte.
/// EN — `nft -f -` script atomically replacing the LanPulse table. Shared limits count
///      TCP and UDP together; excess is dropped and TCP adapts.
pub fn nft_script(plan: &EnforcementPlan) -> String {
    let mut limits = String::new();
    let mut input = String::new();
    let mut output = String::new();
    for rule in plan.rules.iter().filter(|rule| !rule.is_idle()) {
        let id = rule.id;
        if let Some(rate) = rule.down_bytes_per_sec.filter(|_| !rule.blocked) {
            let burst = nft_burst(rate);
            limits.push_str(&format!("  limit down{id} {{ rate over {rate} bytes/second burst {burst} bytes }}\n"));
        }
        if let Some(rate) = rule.up_bytes_per_sec.filter(|_| !rule.blocked) {
            let burst = nft_burst(rate);
            limits.push_str(&format!("  limit up{id} {{ rate over {rate} bytes/second burst {burst} bytes }}\n"));
        }
        nft_rate_rule(rule, "dport", &format!("down{id}"), rule.down_bytes_per_sec.is_some(), &mut input);
        nft_rate_rule(rule, "sport", &format!("up{id}"), rule.up_bytes_per_sec.is_some(), &mut output);
    }
    format!(
        "add table inet {NFT_TABLE}\ndelete table inet {NFT_TABLE}\ntable inet {NFT_TABLE} {{\n{limits}  chain input {{\n    type filter hook input priority 0; policy accept;\n    iif \"lo\" accept\n{input}  }}\n  chain output {{\n    type filter hook output priority 0; policy accept;\n    oif \"lo\" accept\n{output}  }}\n}}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rate_rule() -> LimitRule {
        LimitRule {
            id: 2,
            down_bytes_per_sec: Some(125_000),
            up_bytes_per_sec: None,
            blocked: false,
            tcp_ports: vec![50001, 50000, 50001],
            udp_ports: vec![],
            pids: vec![],
        }
    }

    #[test]
    fn pf_rate_rules_are_directional() {
        let text = pf_rules(&EnforcementPlan { rules: vec![rate_rule()] });
        assert_eq!(text, "dummynet in quick on ! lo0 proto tcp from any to any port { 50000, 50001 } pipe 41004\n");
        assert_eq!(dummynet_pipes(&EnforcementPlan { rules: vec![rate_rule()] }), vec![(41004, 1_000_000)]);
    }

    #[test]
    fn pf_upload_rule_is_quick_and_uses_the_source_port() {
        let rule = LimitRule { down_bytes_per_sec: None, up_bytes_per_sec: Some(1000), ..rate_rule() };
        let text = pf_rules(&EnforcementPlan { rules: vec![rule] });
        assert_eq!(text, "dummynet out quick on ! lo0 proto tcp from any port { 50000, 50001 } to any pipe 41005\n");
    }

    #[test]
    fn pf_block_covers_both_directions_and_wins_over_rates() {
        let rule = LimitRule { blocked: true, ..rate_rule() };
        let plan = EnforcementPlan { rules: vec![rule] };
        let text = pf_rules(&plan);
        assert!(text.contains("block drop in quick on ! lo0 proto tcp from any to any port { 50000, 50001 }"));
        assert!(text.contains("block drop out quick on ! lo0 proto tcp from any port { 50000, 50001 } to any"));
        assert!(!text.contains("dummynet"));
        assert!(dummynet_pipes(&plan).is_empty());
    }

    #[test]
    fn idle_rules_generate_nothing() {
        let rule = LimitRule { tcp_ports: vec![], ..rate_rule() };
        assert_eq!(pf_rules(&EnforcementPlan { rules: vec![rule] }), "");
    }

    #[test]
    fn nft_script_is_atomic_and_keeps_loopback_free() {
        let script = nft_script(&EnforcementPlan { rules: vec![rate_rule()] });
        assert!(script.starts_with("add table inet lanpulse\ndelete table inet lanpulse\n"));
        assert!(script.contains("limit down2 { rate over 125000 bytes/second burst 16384 bytes }"));
        assert!(script.contains("tcp dport { 50000, 50001 } limit name \"down2\" drop"));
        assert!(script.contains("iif \"lo\" accept"));
        assert!(!script.contains("sport {"));
    }

    #[test]
    fn nft_block_drops_both_directions() {
        let rule = LimitRule { blocked: true, ..rate_rule() };
        let script = nft_script(&EnforcementPlan { rules: vec![rule] });
        assert!(script.contains("tcp dport { 50000, 50001 } drop"));
        assert!(script.contains("tcp sport { 50000, 50001 } drop"));
        assert!(!script.contains("limit down2"));
    }
}
