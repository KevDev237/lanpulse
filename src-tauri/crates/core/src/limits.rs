//! FR — Règles métier des quotas par application : blocage et seuils d'alerte.
//! EN — Business rules of per-application quotas: blocking and alert thresholds.

use serde::Serialize;

/// FR — Période de quota ayant provoqué un blocage.
/// EN — Quota period that caused a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaPeriod {
    Daily,
    Monthly,
}

/// FR — Forfait et consommation d'une application sur une période.
/// EN — Quota and consumption of an application over one period.
#[derive(Debug, Clone, Copy, Default)]
pub struct QuotaUsage {
    pub quota_bytes: Option<u64>,
    pub used_bytes: u64,
    /// FR — Vrai si l'utilisateur a débloqué l'application pour la période en cours.
    /// EN — True when the user unblocked the application for the current period.
    pub unblocked: bool,
}

impl QuotaUsage {
    fn exceeded(&self) -> bool {
        !self.unblocked && self.quota_bytes.is_some_and(|quota| self.used_bytes >= quota)
    }

    /// FR — Plus haut seuil d'alerte atteint (80 ou 100), sans objet si l'application a été débloquée.
    /// EN — Highest alert threshold reached (80 or 100), not applicable once the application is unblocked.
    pub fn alert_level(&self) -> Option<u8> {
        let quota = self.quota_bytes?;
        if self.unblocked || quota == 0 {
            return None;
        }
        let percent = self.used_bytes.saturating_mul(100) / quota;
        match percent {
            100.. => Some(100),
            80..=99 => Some(80),
            _ => None,
        }
    }
}

/// FR — Période qui bloque l'application ; le mois prime car il dure plus longtemps.
/// EN — Period that blocks the application; the month wins because it lasts longer.
pub fn blocking_period(daily: QuotaUsage, monthly: QuotaUsage) -> Option<QuotaPeriod> {
    if monthly.exceeded() {
        Some(QuotaPeriod::Monthly)
    } else if daily.exceeded() {
        Some(QuotaPeriod::Daily)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(quota: u64, used: u64) -> QuotaUsage {
        QuotaUsage { quota_bytes: Some(quota), used_bytes: used, unblocked: false }
    }

    #[test]
    fn blocks_exactly_at_the_quota() {
        assert_eq!(blocking_period(usage(100, 99), QuotaUsage::default()), None);
        assert_eq!(blocking_period(usage(100, 100), QuotaUsage::default()), Some(QuotaPeriod::Daily));
    }

    #[test]
    fn month_wins_over_day() {
        assert_eq!(blocking_period(usage(10, 20), usage(10, 20)), Some(QuotaPeriod::Monthly));
    }

    #[test]
    fn manual_unblock_lifts_only_its_period() {
        let lifted = QuotaUsage { unblocked: true, ..usage(10, 20) };
        assert_eq!(blocking_period(lifted, QuotaUsage::default()), None);
        assert_eq!(blocking_period(lifted, usage(10, 20)), Some(QuotaPeriod::Monthly));
    }

    #[test]
    fn alert_levels() {
        assert_eq!(usage(100, 79).alert_level(), None);
        assert_eq!(usage(100, 80).alert_level(), Some(80));
        assert_eq!(usage(100, 100).alert_level(), Some(100));
        assert_eq!(QuotaUsage { unblocked: true, ..usage(100, 100) }.alert_level(), None);
    }
}
