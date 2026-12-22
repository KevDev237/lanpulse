//! FR — Limitation sur macOS : pf et dummynet, intégrés au système. La mesure est faite
//!      par l'application avec `nettop`, qui ne demande aucun droit.
//! EN — Limiting on macOS: pf and dummynet, built into the system. Measuring is done by
//!      the application with `nettop`, which needs no rights.

use lanpulse_core::firewall::{dummynet_pipes, pf_rules, PF_ANCHOR};
use lanpulse_core::protocol::EnforcementPlan;
use std::io::Write;
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use crate::usage::UsageCollector;

const PFCTL: &str = "/sbin/pfctl";
const DNCTL: &str = "/usr/sbin/dnctl";

fn run(program: &str, args: &[&str], input: Option<&str>) -> Result<Output, String> {
    let mut command = Command::new(program);
    command.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() });
    let mut child = command.spawn().map_err(|e| e.to_string())?;
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        stdin.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    }
    child.wait_with_output().map_err(|e| e.to_string())
}

fn run_checked(program: &str, args: &[&str], input: Option<&str>) -> Result<Output, String> {
    let output = run(program, args, input)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// FR — Applique les plans avec pf et dummynet.
/// EN — Enforces plans with pf and dummynet.
#[derive(Default)]
pub struct Enforcer {
    pf_token: Option<String>,
    /// FR — Tuyaux configurés : (numéro, débit en bits/s).
    /// EN — Configured pipes: (number, rate in bits/s).
    pipes: Vec<(u32, u64)>,
}

impl Enforcer {
    /// FR — Crée l'exécutant, sans rien modifier.
    /// EN — Creates the enforcer without changing anything.
    pub fn new() -> Self {
        Self::default()
    }

    fn enable_pf(&mut self) -> Result<(), String> {
        // Sans le jeu de règles principal, l'ancre com.apple ne serait jamais évaluée.
        let anchors = run_checked(PFCTL, &["-s", "Anchors"], None)?;
        if !String::from_utf8_lossy(&anchors.stdout).contains("com.apple") {
            run_checked(PFCTL, &["-q", "-f", "/etc/pf.conf"], None)?;
        }
        if self.pf_token.is_none() {
            let output = run_checked(PFCTL, &["-E"], None)?;
            let text = String::from_utf8_lossy(&output.stderr);
            self.pf_token = text
                .lines()
                .find_map(|line| line.strip_prefix("Token : "))
                .map(|token| token.trim().to_string());
        }
        Ok(())
    }

    /// FR — Remplace les règles actives par celles du plan.
    /// EN — Replaces the active rules with those of the plan.
    pub fn apply(&mut self, plan: &EnforcementPlan) -> Result<(), String> {
        let rules = pf_rules(plan);
        if rules.is_empty() {
            self.clear();
            return Ok(());
        }
        self.enable_pf()?;
        let pipes = dummynet_pipes(plan);
        // Un tuyau inchangé garde sa file : le reconfigurer à chaque nouveau port la viderait.
        for (pipe, bits) in pipes.iter().filter(|pipe| !self.pipes.contains(pipe)) {
            let (number, bandwidth) = (pipe.to_string(), format!("{bits}bit/s"));
            run_checked(DNCTL, &["pipe", &number, "config", "bw", &bandwidth], None)?;
        }
        run_checked(PFCTL, &["-q", "-a", PF_ANCHOR, "-f", "-"], Some(&rules))?;
        for (pipe, _) in self.pipes.iter().filter(|(old, _)| !pipes.iter().any(|(kept, _)| kept == old)) {
            let _ = run(DNCTL, &["pipe", "delete", &pipe.to_string()], None);
        }
        self.pipes = pipes;
        Ok(())
    }

    /// FR — Retire l'ancre, les tuyaux de LanPulse et sa référence sur pf.
    /// EN — Removes the anchor, the LanPulse pipes and its reference on pf.
    pub fn clear(&mut self) {
        let _ = run(PFCTL, &["-q", "-a", PF_ANCHOR, "-F", "all"], None);
        for (pipe, _) in self.pipes.drain(..) {
            let _ = run(DNCTL, &["pipe", "delete", &pipe.to_string()], None);
        }
        if let Some(token) = self.pf_token.take() {
            let _ = run(PFCTL, &["-X", &token], None);
        }
    }
}

/// FR — Rien à capturer ici : l'application lit `nettop`.
/// EN — Nothing to capture here: the application reads `nettop`.
pub fn spawn_capture(_usage: Arc<UsageCollector>) {}
