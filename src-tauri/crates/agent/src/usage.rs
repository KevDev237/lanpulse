//! FR — Accumule les mesures jusqu'au prochain échange avec l'application.
//! EN — Accumulates measurements until the next exchange with the application.

use lanpulse_core::protocol::{ProcessUsage, ProtocolUsage, UsageBatch};
use std::collections::HashMap;
use std::sync::Mutex;

#[derive(Default)]
struct Totals {
    processes: HashMap<u32, ProcessUsage>,
    protocols: HashMap<String, ProtocolUsage>,
    capture_active: bool,
    capture_message: String,
}

/// FR — Mesures partagées entre la capture et le serveur.
/// EN — Measurements shared between the capture and the server.
#[derive(Default)]
pub struct UsageCollector {
    totals: Mutex<Totals>,
}

impl UsageCollector {
    /// FR — Ajoute du trafic à un processus ; `local` : échangé avec le réseau local.
    /// EN — Adds traffic to a process; `local`: exchanged with the local network.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn add_process(&self, pid: u32, name: &str, rx: u64, tx: u64, local: bool) {
        let mut totals = self.totals.lock().unwrap();
        let entry = totals
            .processes
            .entry(pid)
            .or_insert_with(|| ProcessUsage { pid, name: name.to_string(), ..Default::default() });
        entry.rx += rx;
        entry.tx += tx;
        if local {
            entry.local_rx += rx;
            entry.local_tx += tx;
        }
    }

    /// FR — Ajoute du trafic à un protocole.
    /// EN — Adds traffic to a protocol.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn add_protocol(&self, name: &str, rx: u64, tx: u64) {
        let mut totals = self.totals.lock().unwrap();
        let entry = totals
            .protocols
            .entry(name.to_string())
            .or_insert_with(|| ProtocolUsage { name: name.to_string(), rx: 0, tx: 0 });
        entry.rx += rx;
        entry.tx += tx;
    }

    /// FR — Publie l'état de la capture.
    /// EN — Publishes the capture state.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn set_capture(&self, active: bool, message: impl Into<String>) {
        let mut totals = self.totals.lock().unwrap();
        totals.capture_active = active;
        totals.capture_message = message.into();
    }

    /// FR — Remet le lot accumulé et repart de zéro.
    /// EN — Hands over the accumulated batch and starts again from zero.
    pub fn take(&self) -> UsageBatch {
        let mut totals = self.totals.lock().unwrap();
        UsageBatch {
            processes: std::mem::take(&mut totals.processes).into_values().collect(),
            protocols: std::mem::take(&mut totals.protocols).into_values().collect(),
            capture_active: totals.capture_active,
            capture_message: totals.capture_message.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_resets_counters_but_keeps_capture_state() {
        let collector = UsageCollector::default();
        collector.set_capture(true, "ok");
        collector.add_process(5, "curl", 10, 1, false);
        collector.add_process(5, "curl", 5, 1, true);
        collector.add_protocol("TCP", 15, 2);
        let batch = collector.take();
        assert_eq!(batch.processes[0].rx, 15);
        assert_eq!((batch.processes[0].local_rx, batch.processes[0].local_tx), (5, 1));
        assert_eq!(batch.protocols[0].tx, 2);
        let next = collector.take();
        assert!(next.processes.is_empty());
        assert!(next.capture_active);
    }
}
