//! FR — Cadencement des paquets d'une règle de débit (Windows, où l'agent relaie chaque paquet).
//! EN — Packet pacing for a rate rule (Windows, where the agent relays every packet).

/// FR — Attente maximale avant d'abandonner un paquet : TCP s'adapte alors au débit voulu.
/// EN — Maximum wait before dropping a packet: TCP then adapts to the wanted rate.
pub const MAX_QUEUE_SECS: f64 = 0.3;
/// FR — Rafale tolérée après un silence.
/// EN — Burst tolerated after a silence.
pub const BURST_SECS: f64 = 0.05;

/// FR — Horloge virtuelle de sortie d'une règle.
/// EN — Virtual departure clock of one rule.
#[derive(Debug, Clone, Copy)]
pub struct Pacer {
    bytes_per_sec: f64,
    next_free: f64,
}

impl Pacer {
    /// FR — Crée le cadenceur d'un débit strictement positif.
    /// EN — Creates the pacer of a strictly positive rate.
    pub fn new(bytes_per_sec: u64) -> Self {
        Self { bytes_per_sec: bytes_per_sec.max(1) as f64, next_free: 0.0 }
    }

    /// FR — Vrai si ce cadenceur applique déjà ce débit.
    /// EN — True when this pacer already enforces this rate.
    pub fn paces(&self, bytes_per_sec: u64) -> bool {
        self.bytes_per_sec == bytes_per_sec.max(1) as f64
    }

    /// FR — Retourne le délai avant envoi, ou `None` si le paquet doit être abandonné.
    /// EN — Returns the delay before sending, or `None` when the packet must be dropped.
    pub fn schedule(&mut self, now: f64, len: usize) -> Option<f64> {
        let start = self.next_free.max(now - BURST_SECS);
        let delay = (start - now).max(0.0);
        if delay > MAX_QUEUE_SECS {
            return None;
        }
        self.next_free = start + len as f64 / self.bytes_per_sec;
        Some(delay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_run_throughput_matches_the_rate() {
        let mut pacer = Pacer::new(100_000);
        let (mut sent, mut now) = (0usize, 0.0);
        while now < 10.0 {
            if pacer.schedule(now, 1500).is_some() {
                sent += 1500;
            }
            now += 0.001;
        }
        let measured = sent as f64 / 10.0;
        assert!((95_000.0..=115_000.0).contains(&measured), "{measured}");
    }

    #[test]
    fn drops_once_the_queue_is_full() {
        let mut pacer = Pacer::new(1000);
        assert_eq!(pacer.schedule(10.0, 1000), Some(0.0));
        assert!(pacer.schedule(10.0, 1000).is_none());
    }
}
