//! Stockage local SQLite : réseaux connus, sessions, consommation journalière,
//! consommation par application, pairs vus, personnes et regroupements.
//!
//! FR — Le trafic passe par deux étapes : `store_samples` écrit toutes les 500 ms dans la
//!      table temporaire `usage_samples`, puis `compact_samples` compile toutes les 10 s
//!      ces lignes dans les tables courantes et les supprime, en une seule transaction :
//!      un arrêt brutal ne perd que la dernière demi-seconde et ne compte rien deux fois.
//! EN — Traffic goes through two steps: `store_samples` writes every 500 ms to the staging
//!      table `usage_samples`, then `compact_samples` compiles those rows every 10 s into
//!      the regular tables and deletes them, in a single transaction: an abrupt stop only
//!      loses the last half second and never counts anything twice.

use chrono::{Datelike, Duration, Local, NaiveDate, Timelike};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

use crate::wifi::NetworkInfo;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Bytes {
    pub rx: u64,
    pub tx: u64,
}

impl Bytes {
    pub fn add(&mut self, o: Bytes) {
        self.rx += o.rx;
        self.tx += o.tx;
    }

    pub fn total(self) -> u64 {
        self.rx + self.tx
    }
}

/// FR — Choix fait pour une application signalée : exclue des totaux ou comptée malgré tout.
/// EN — Choice made for a reported application: excluded from totals or counted anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AccountingMode {
    Excluded,
    Counted,
}

impl AccountingMode {
    fn as_db(self) -> &'static str {
        match self {
            Self::Excluded => "EXCLUDED",
            Self::Counted => "COUNTED",
        }
    }

    fn from_db(value: &str) -> Option<Self> {
        match value {
            "EXCLUDED" => Some(Self::Excluded),
            "COUNTED" => Some(Self::Counted),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionTotals {
    pub rx: u64,
    pub tx: u64,
    /// Début de la session (timestamp Unix, secondes).
    pub since: i64,
    /// Fin de la session, absente si la session est en cours.
    pub until: Option<i64>,
}

/// Totaux par période, tels qu'affichés localement et partagés avec les pairs.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PeriodTotals {
    pub session: SessionTotals,
    pub day: Bytes,
    pub week: Bytes,
    pub month: Bytes,
}

#[derive(Debug, Clone, Serialize)]
pub struct NetworkRow {
    pub id: String,
    pub name: String,
    pub ssid: Option<String>,
    pub kind: String,
    pub gateway_ip: Option<String>,
    pub first_seen: i64,
    pub last_seen: i64,
    pub daily_quota_mb: Option<u64>,
    pub monthly_quota_mb: Option<u64>,
    pub totals: PeriodTotals,
    pub sessions: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppRow {
    pub app: String,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DayRow {
    pub day: String,
    pub rx: u64,
    pub tx: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Person {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerRow {
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub network_id: String,
    pub last_seen: i64,
    pub payload: String,
}

/// FR — Consommation d'une application par jour, pour les graphiques empilés.
/// EN — Application usage per day, for stacked charts.
#[derive(Debug, Clone, Serialize)]
pub struct AppDayRow {
    pub day: String,
    pub app: String,
    pub rx: u64,
    pub tx: u64,
}

/// FR — Consommation d'un processus sur une période.
/// EN — Usage of one process over a period.
#[derive(Debug, Clone, Serialize)]
pub struct ProcessUsageRow {
    pub app: String,
    pub process: String,
    pub rx: u64,
    pub tx: u64,
}

/// FR — Consommation cumulée par jour de la semaine et par heure.
/// EN — Usage accumulated by weekday and hour.
#[derive(Debug, Clone, Serialize)]
pub struct HourlyRow {
    pub day: String,
    pub hour: u32,
    pub rx: u64,
    pub tx: u64,
}

/// FR — Limites d'une application, enregistrées en octets.
/// EN — Limits of an application, stored in bytes.
#[derive(Debug, Clone, Serialize)]
pub struct AppLimitRow {
    pub app: String,
    pub enabled: bool,
    pub down_bytes_per_sec: Option<u64>,
    pub up_bytes_per_sec: Option<u64>,
    pub daily_quota_bytes: Option<u64>,
    pub monthly_quota_bytes: Option<u64>,
    pub unblocked_day: Option<String>,
    pub unblocked_month: Option<String>,
}

/// FR — Lot de consommation d'une tranche de 500 ms.
/// EN — Usage batch of one 500 ms slice.
#[derive(Debug, Default)]
pub struct SampleBatch<'a> {
    pub network_id: &'a str,
    pub session_id: Option<i64>,
    pub total: Bytes,
    /// FR — Consommation par couple (application, processus).
    /// EN — Usage per (application, process) pair.
    pub processes: HashMap<(String, String), Bytes>,
}

pub struct Db {
    conn: Connection,
}

pub fn today() -> String {
    Local::now().date_naive().format("%Y-%m-%d").to_string()
}

fn day_str(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

/// Bornes (incluses) des périodes jour, semaine (lundi) et mois.
fn period_bounds() -> (String, String, String) {
    let d = Local::now().date_naive();
    let week_start = d - Duration::days(d.weekday().num_days_from_monday() as i64);
    let month_start = d.with_day(1).unwrap_or(d);
    (day_str(d), day_str(week_start), day_str(month_start))
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS networks (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, ssid TEXT, kind TEXT NOT NULL,
                gateway_ip TEXT, first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL,
                daily_quota_mb INTEGER, monthly_quota_mb INTEGER
            );
            CREATE TABLE IF NOT EXISTS network_aliases (
                alias TEXT PRIMARY KEY, network_id TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_network_aliases_network ON network_aliases(network_id);
            CREATE TABLE IF NOT EXISTS sessions (
                id INTEGER PRIMARY KEY AUTOINCREMENT, network_id TEXT NOT NULL,
                start_ts INTEGER NOT NULL, end_ts INTEGER, rx INTEGER NOT NULL DEFAULT 0,
                tx INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_net ON sessions(network_id, start_ts);
            CREATE TABLE IF NOT EXISTS usage_daily (
                network_id TEXT NOT NULL, day TEXT NOT NULL,
                rx INTEGER NOT NULL DEFAULT 0, tx INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (network_id, day)
            );
            CREATE TABLE IF NOT EXISTS app_usage (
                network_id TEXT NOT NULL, day TEXT NOT NULL, app TEXT NOT NULL,
                rx INTEGER NOT NULL DEFAULT 0, tx INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (network_id, day, app)
            );
            CREATE TABLE IF NOT EXISTS usage_samples (
                id INTEGER PRIMARY KEY AUTOINCREMENT, network_id TEXT NOT NULL, session_id INTEGER,
                day TEXT NOT NULL, hour INTEGER NOT NULL, app TEXT, process TEXT,
                rx INTEGER NOT NULL DEFAULT 0, tx INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS usage_hourly (
                network_id TEXT NOT NULL, day TEXT NOT NULL, hour INTEGER NOT NULL,
                rx INTEGER NOT NULL DEFAULT 0, tx INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (network_id, day, hour)
            );
            CREATE TABLE IF NOT EXISTS process_usage (
                network_id TEXT NOT NULL, day TEXT NOT NULL, app TEXT NOT NULL, process TEXT NOT NULL,
                rx INTEGER NOT NULL DEFAULT 0, tx INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (network_id, day, app, process)
            );
            CREATE TABLE IF NOT EXISTS app_limits (
                app TEXT PRIMARY KEY, enabled INTEGER NOT NULL DEFAULT 1,
                down_bytes_per_sec INTEGER, up_bytes_per_sec INTEGER,
                daily_quota_bytes INTEGER, monthly_quota_bytes INTEGER,
                unblocked_day TEXT, unblocked_month TEXT
            );
            CREATE TABLE IF NOT EXISTS app_accounting (
                app TEXT PRIMARY KEY,
                mode TEXT NOT NULL CHECK (mode IN ('EXCLUDED', 'COUNTED')),
                decided_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS peers (
                device_id TEXT PRIMARY KEY, device_name TEXT NOT NULL, os TEXT NOT NULL,
                network_id TEXT NOT NULL, last_seen INTEGER NOT NULL, payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS persons (
                id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE
            );
            CREATE TABLE IF NOT EXISTS device_person (
                device_id TEXT PRIMARY KEY,
                person_id INTEGER NOT NULL REFERENCES persons(id) ON DELETE CASCADE
            );
            "#,
        )?;
        let mut db = Self { conn };
        db.merge_duplicate_networks(path)?;
        // Les échantillons laissés par un arrêt brutal comptent avant la clôture des sessions.
        db.compact_samples(chrono::Utc::now().timestamp())?;
        let conn = &db.conn;
        // Une session restée ouverte (arrêt brutal) est clôturée au démarrage.
        conn.execute(
            "UPDATE sessions SET end_ts = start_ts WHERE end_ts IS NULL AND rx = 0 AND tx = 0",
            [],
        )?;
        conn.execute(
            "UPDATE sessions SET end_ts = strftime('%s','now') WHERE end_ts IS NULL",
            [],
        )?;
        Ok(db)
    }

    // ---------- Réglages ----------

    pub fn get_setting(&self, key: &str) -> Option<String> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    // ---------- Réseaux et sessions ----------

    /// FR — Rattache le réseau détecté à un réseau connu par l'un de ses alias, en priorité son
    ///      nom Wi-Fi, puis l'enregistre et fixe `n.id` et `n.name` (le nom choisi par
    ///      l'utilisateur est gardé). Un réseau sans nom Wi-Fi retrouvé par sa passerelle ou par
    ///      le téléphone qui partage sa connexion est fusionné dans celui-ci. Retourne les
    ///      identifiants fusionnés.
    /// EN — Maps the detected network to a known network through one of its aliases, its Wi-Fi
    ///      name first, then stores it and sets `n.id` and `n.name` (the name chosen by the user
    ///      is kept). A network without Wi-Fi name found through its gateway or through the
    ///      phone sharing its connection is merged into this one. Returns the merged identifiers.
    pub fn resolve_network(&mut self, n: &mut NetworkInfo, now: i64) -> rusqlite::Result<Vec<String>> {
        let aliases = n.aliases();
        let transaction = self.conn.transaction()?;
        let mut known: Vec<String> = Vec::new();
        for alias in &aliases {
            let found: Option<String> = transaction
                .query_row("SELECT network_id FROM network_aliases WHERE alias = ?1", [alias], |r| r.get(0))
                .optional()?;
            if let Some(id) = found.filter(|id| !known.contains(id)) {
                known.push(id);
            }
        }
        let target = known.first().cloned().unwrap_or_else(|| aliases[0].clone());
        let mut merged = Vec::new();
        for other in known.iter().skip(1) {
            let ssid: Option<String> = transaction
                .query_row("SELECT ssid FROM networks WHERE id = ?1", [other], |r| r.get(0))
                .optional()?
                .flatten();
            // Deux noms Wi-Fi distincts sur un même routeur restent deux réseaux.
            if ssid.is_none() {
                merge_network(&transaction, other, &target)?;
                merged.push(other.clone());
            }
        }
        n.id = target;
        upsert_network(&transaction, n, now)?;
        for alias in &aliases {
            transaction.execute(
                "INSERT INTO network_aliases(alias, network_id) VALUES (?1, ?2)
                 ON CONFLICT(alias) DO UPDATE SET network_id = excluded.network_id",
                params![alias, n.id],
            )?;
        }
        n.name = transaction.query_row("SELECT name FROM networks WHERE id = ?1", [&n.id], |r| r.get(0))?;
        transaction.commit()?;
        Ok(merged)
    }

    /// FR — Réseau désigné par un identifiant annoncé par une autre machine, s'il est connu ici.
    /// EN — Network designated by an identifier announced by another machine, when known here.
    pub fn network_for_alias(&self, alias: &str) -> Option<String> {
        self.conn
            .query_row("SELECT network_id FROM network_aliases WHERE alias = ?1", [alias], |r| r.get(0))
            .optional()
            .ok()
            .flatten()
    }

    /// FR — Construit les alias des réseaux enregistrés avant leur apparition, et fusionne les
    ///      réseaux de même nom Wi-Fi qu'une passerelle à adresse changeante avait séparés. Une
    ///      copie de la base est faite avant toute fusion.
    /// EN — Builds the aliases of networks stored before they existed, and merges networks with
    ///      the same Wi-Fi name that a gateway with a changing address had split. A copy of the
    ///      database is made before any merge.
    fn merge_duplicate_networks(&mut self, path: &Path) -> rusqlite::Result<()> {
        if self.get_setting("network_aliases_built").is_some() {
            return Ok(());
        }
        let duplicates: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM (SELECT ssid FROM networks WHERE ssid IS NOT NULL GROUP BY ssid HAVING COUNT(*) > 1)",
            [],
            |r| r.get(0),
        )?;
        if duplicates > 0 {
            let backup = path.with_file_name("lanpulse-before-network-merge.sqlite");
            if !backup.exists() {
                self.conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()])?;
            }
        }
        let transaction = self.conn.transaction()?;
        let networks: Vec<(String, Option<String>)> = {
            let mut statement = transaction.prepare("SELECT id, ssid FROM networks ORDER BY last_seen DESC")?;
            let rows = statement.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
            rows
        };
        // Le réseau vu le plus récemment garde son identifiant.
        let mut keepers: HashMap<String, String> = HashMap::new();
        for (id, ssid) in networks {
            let target = match &ssid {
                Some(ssid) => keepers.entry(ssid.clone()).or_insert_with(|| id.clone()).clone(),
                None => id.clone(),
            };
            if target != id {
                merge_network(&transaction, &id, &target)?;
            }
            transaction.execute("INSERT OR IGNORE INTO network_aliases(alias, network_id) VALUES (?1, ?2)", params![id, target])?;
            if let Some(ssid) = ssid {
                transaction.execute(
                    "INSERT OR IGNORE INTO network_aliases(alias, network_id) VALUES (?1, ?2)",
                    params![format!("ssid-{ssid}"), target],
                )?;
            }
        }
        transaction.execute("INSERT INTO settings(key, value) VALUES ('network_aliases_built', '1')", [])?;
        transaction.commit()
    }

    #[cfg(test)]
    fn upsert_network(&self, n: &NetworkInfo, now: i64) -> rusqlite::Result<()> {
        upsert_network(&self.conn, n, now)
    }
    pub fn open_session(&self, network_id: &str, now: i64) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO sessions(network_id, start_ts) VALUES (?1, ?2)",
            params![network_id, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn close_session(&self, session_id: i64, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE sessions SET end_ts = ?2 WHERE id = ?1",
            params![session_id, now],
        )?;
        Ok(())
    }

    /// FR — Écrit une tranche de 500 ms dans la table temporaire : une ligne pour le total de
    ///      l'interface (`app` vide), puis une par processus actif.
    /// EN — Writes a 500 ms slice to the staging table: one row for the interface total
    ///      (empty `app`), then one per active process.
    pub fn store_samples(&mut self, batch: &SampleBatch) -> rusqlite::Result<()> {
        if batch.total.rx == 0 && batch.total.tx == 0 && batch.processes.is_empty() {
            return Ok(());
        }
        let now = Local::now();
        let day = now.date_naive().format("%Y-%m-%d").to_string();
        let hour = now.hour();
        let insert = "INSERT INTO usage_samples(network_id, session_id, day, hour, app, process, rx, tx)
                      VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
        let transaction = self.conn.transaction()?;
        {
            let mut statement = transaction.prepare_cached(insert)?;
            statement.execute(params![
                batch.network_id,
                batch.session_id,
                day,
                hour,
                Option::<&str>::None,
                Option::<&str>::None,
                batch.total.rx as i64,
                batch.total.tx as i64
            ])?;
            for ((app, process), bytes) in &batch.processes {
                if bytes.rx == 0 && bytes.tx == 0 {
                    continue;
                }
                statement.execute(params![
                    batch.network_id,
                    batch.session_id,
                    day,
                    hour,
                    app,
                    process,
                    bytes.rx as i64,
                    bytes.tx as i64
                ])?;
            }
        }
        transaction.commit()
    }

    /// FR — Compile la table temporaire dans les tables courantes, puis la vide.
    /// EN — Compiles the staging table into the regular tables, then empties it.
    pub fn compact_samples(&mut self, now: i64) -> rusqlite::Result<()> {
        let transaction = self.conn.transaction()?;
        let last_id: Option<i64> =
            transaction.query_row("SELECT MAX(id) FROM usage_samples", [], |row| row.get(0))?;
        let Some(last_id) = last_id else { return Ok(()) };
        transaction.execute(
            "INSERT INTO usage_daily(network_id, day, rx, tx)
             SELECT network_id, day, SUM(rx), SUM(tx) FROM usage_samples
             WHERE id <= ?1 AND app IS NULL GROUP BY network_id, day
             ON CONFLICT(network_id, day) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx",
            [last_id],
        )?;
        transaction.execute(
            "INSERT INTO usage_hourly(network_id, day, hour, rx, tx)
             SELECT network_id, day, hour, SUM(rx), SUM(tx) FROM usage_samples
             WHERE id <= ?1 AND app IS NULL GROUP BY network_id, day, hour
             ON CONFLICT(network_id, day, hour) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx",
            [last_id],
        )?;
        transaction.execute(
            "INSERT INTO app_usage(network_id, day, app, rx, tx)
             SELECT network_id, day, app, SUM(rx), SUM(tx) FROM usage_samples
             WHERE id <= ?1 AND app IS NOT NULL GROUP BY network_id, day, app
             ON CONFLICT(network_id, day, app) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx",
            [last_id],
        )?;
        transaction.execute(
            "INSERT INTO process_usage(network_id, day, app, process, rx, tx)
             SELECT network_id, day, app, process, SUM(rx), SUM(tx) FROM usage_samples
             WHERE id <= ?1 AND app IS NOT NULL GROUP BY network_id, day, app, process
             ON CONFLICT(network_id, day, app, process) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx",
            [last_id],
        )?;
        transaction.execute(
            "UPDATE sessions SET
               rx = rx + COALESCE((SELECT SUM(rx) FROM usage_samples u
                                   WHERE u.id <= ?1 AND u.app IS NULL AND u.session_id = sessions.id), 0),
               tx = tx + COALESCE((SELECT SUM(tx) FROM usage_samples u
                                   WHERE u.id <= ?1 AND u.app IS NULL AND u.session_id = sessions.id), 0)
             WHERE id IN (SELECT DISTINCT session_id FROM usage_samples WHERE id <= ?1 AND app IS NULL)",
            [last_id],
        )?;
        transaction.execute(
            "UPDATE networks SET last_seen = ?2
             WHERE id IN (SELECT DISTINCT network_id FROM usage_samples WHERE id <= ?1)",
            params![last_id, now],
        )?;
        transaction.execute("DELETE FROM usage_samples WHERE id <= ?1", [last_id])?;
        transaction.commit()
    }

    fn sum_since(&self, network_id: &str, from_day: &str) -> Bytes {
        self.conn
            .query_row(
                "SELECT COALESCE(SUM(rx),0), COALESCE(SUM(tx),0) FROM (
                   SELECT rx, tx FROM usage_daily WHERE network_id = ?1 AND day >= ?2
                   UNION ALL
                   SELECT rx, tx FROM usage_samples
                   WHERE network_id = ?1 AND day >= ?2 AND app IS NULL
                 )",
                params![network_id, from_day],
                |r| {
                    Ok(Bytes {
                        rx: r.get::<_, i64>(0)? as u64,
                        tx: r.get::<_, i64>(1)? as u64,
                    })
                },
            )
            .unwrap_or_default()
    }

    /// Session en cours sur ce réseau, ou à défaut la dernière session connue.
    pub fn last_session(&self, network_id: &str) -> SessionTotals {
        self.conn
            .query_row(
                "SELECT start_ts, end_ts,
                        rx + COALESCE((SELECT SUM(u.rx) FROM usage_samples u
                                       WHERE u.session_id = sessions.id AND u.app IS NULL), 0),
                        tx + COALESCE((SELECT SUM(u.tx) FROM usage_samples u
                                       WHERE u.session_id = sessions.id AND u.app IS NULL), 0)
                 FROM sessions WHERE network_id = ?1
                 ORDER BY (end_ts IS NULL) DESC, start_ts DESC LIMIT 1",
                [network_id],
                |r| {
                    Ok(SessionTotals {
                        since: r.get(0)?,
                        until: r.get(1)?,
                        rx: r.get::<_, i64>(2)? as u64,
                        tx: r.get::<_, i64>(3)? as u64,
                    })
                },
            )
            .unwrap_or_default()
    }

    /// Totaux enregistrés (hors lot non encore écrit, ajouté par l'appelant).
    pub fn period_totals(&self, network_id: &str) -> PeriodTotals {
        let (d, w, m) = period_bounds();
        PeriodTotals {
            session: self.last_session(network_id),
            day: self.sum_since(network_id, &d),
            week: self.sum_since(network_id, &w),
            month: self.sum_since(network_id, &m),
        }
    }

    pub fn networks(&self) -> rusqlite::Result<Vec<NetworkRow>> {
        let mut st = self.conn.prepare(
            "SELECT n.id, n.name, n.ssid, n.kind, n.gateway_ip, n.first_seen, n.last_seen,
                    n.daily_quota_mb, n.monthly_quota_mb,
                    (SELECT COUNT(*) FROM sessions s WHERE s.network_id = n.id)
             FROM networks n ORDER BY n.last_seen DESC",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(NetworkRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    ssid: r.get(2)?,
                    kind: r.get(3)?,
                    gateway_ip: r.get(4)?,
                    first_seen: r.get(5)?,
                    last_seen: r.get(6)?,
                    daily_quota_mb: r.get::<_, Option<i64>>(7)?.map(|v| v as u64),
                    monthly_quota_mb: r.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                    totals: PeriodTotals::default(),
                    sessions: r.get::<_, i64>(9)? as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows
            .into_iter()
            .map(|mut n| {
                n.totals = self.period_totals(&n.id);
                n
            })
            .collect())
    }

    pub fn quotas(&self, network_id: &str) -> (Option<u64>, Option<u64>) {
        self.conn
            .query_row(
                "SELECT daily_quota_mb, monthly_quota_mb FROM networks WHERE id = ?1",
                [network_id],
                |r| {
                    Ok((
                        r.get::<_, Option<i64>>(0)?.map(|v| v as u64),
                        r.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                    ))
                },
            )
            .unwrap_or((None, None))
    }

    pub fn set_quota(
        &self,
        network_id: &str,
        daily_mb: Option<u64>,
        monthly_mb: Option<u64>,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE networks SET daily_quota_mb = ?2, monthly_quota_mb = ?3 WHERE id = ?1",
            params![
                network_id,
                daily_mb.map(|v| v as i64),
                monthly_mb.map(|v| v as i64)
            ],
        )?;
        Ok(())
    }

    pub fn rename_network(&self, network_id: &str, name: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE networks SET name = ?2 WHERE id = ?1",
            params![network_id, name],
        )?;
        Ok(())
    }

    /// Consommation par application sur une période ("day", "week", "month").
    pub fn app_usage(&self, network_id: Option<&str>, period: &str) -> rusqlite::Result<Vec<AppRow>> {
        let (d, w, m) = period_bounds();
        let from = match period {
            "week" => w,
            "month" => m,
            _ => d,
        };
        let sql = "SELECT app, SUM(rx), SUM(tx) FROM app_usage
                   WHERE day >= ?1 AND (?2 IS NULL OR network_id = ?2)
                   GROUP BY app ORDER BY SUM(rx) + SUM(tx) DESC LIMIT 50";
        let mut st = self.conn.prepare(sql)?;
        let rows = st
            .query_map(params![from, network_id], |r| {
                Ok(AppRow {
                    app: r.get(0)?,
                    rx: r.get::<_, i64>(1)? as u64,
                    tx: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect();
        rows
    }

    /// Consommation journalière sur les `days` derniers jours.
    pub fn daily_history(&self, network_id: Option<&str>, days: i64) -> rusqlite::Result<Vec<DayRow>> {
        let from = day_str(Local::now().date_naive() - Duration::days(days - 1));
        let mut st = self.conn.prepare(
            "SELECT day, SUM(rx), SUM(tx) FROM usage_daily
             WHERE day >= ?1 AND (?2 IS NULL OR network_id = ?2)
             GROUP BY day ORDER BY day",
        )?;
        let rows = st
            .query_map(params![from, network_id], |r| {
                Ok(DayRow {
                    day: r.get(0)?,
                    rx: r.get::<_, i64>(1)? as u64,
                    tx: r.get::<_, i64>(2)? as u64,
                })
            })?
            .collect();
        rows
    }

    /// FR — Consommation par processus sur une période ("day", "week", "month").
    /// EN — Usage per process over a period ("day", "week", "month").
    pub fn process_usage(&self, network_id: Option<&str>, period: &str) -> rusqlite::Result<Vec<ProcessUsageRow>> {
        let (d, w, m) = period_bounds();
        let from = match period {
            "week" => w,
            "month" => m,
            _ => d,
        };
        let mut statement = self.conn.prepare(
            "SELECT app, process, SUM(rx), SUM(tx) FROM process_usage
             WHERE day >= ?1 AND (?2 IS NULL OR network_id = ?2)
             GROUP BY app, process ORDER BY SUM(rx) + SUM(tx) DESC LIMIT 200",
        )?;
        let rows = statement
            .query_map(params![from, network_id], |r| {
                Ok(ProcessUsageRow {
                    app: r.get(0)?,
                    process: r.get(1)?,
                    rx: r.get::<_, i64>(2)? as u64,
                    tx: r.get::<_, i64>(3)? as u64,
                })
            })?
            .collect();
        rows
    }

    /// FR — Consommation journalière des applications sur les `days` derniers jours.
    /// EN — Daily application usage over the last `days` days.
    pub fn app_daily_history(&self, network_id: Option<&str>, days: i64) -> rusqlite::Result<Vec<AppDayRow>> {
        let from = day_str(Local::now().date_naive() - Duration::days(days - 1));
        let mut statement = self.conn.prepare(
            "SELECT day, app, SUM(rx), SUM(tx) FROM app_usage
             WHERE day >= ?1 AND (?2 IS NULL OR network_id = ?2)
             GROUP BY day, app ORDER BY day",
        )?;
        let rows = statement
            .query_map(params![from, network_id], |r| {
                Ok(AppDayRow {
                    day: r.get(0)?,
                    app: r.get(1)?,
                    rx: r.get::<_, i64>(2)? as u64,
                    tx: r.get::<_, i64>(3)? as u64,
                })
            })?
            .collect();
        rows
    }

    /// FR — Consommation par heure sur les `days` derniers jours.
    /// EN — Hourly usage over the last `days` days.
    pub fn hourly_history(&self, network_id: Option<&str>, days: i64) -> rusqlite::Result<Vec<HourlyRow>> {
        let from = day_str(Local::now().date_naive() - Duration::days(days - 1));
        let mut statement = self.conn.prepare(
            "SELECT day, hour, SUM(rx), SUM(tx) FROM usage_hourly
             WHERE day >= ?1 AND (?2 IS NULL OR network_id = ?2)
             GROUP BY day, hour ORDER BY day, hour",
        )?;
        let rows = statement
            .query_map(params![from, network_id], |r| {
                Ok(HourlyRow {
                    day: r.get(0)?,
                    hour: r.get(1)?,
                    rx: r.get::<_, i64>(2)? as u64,
                    tx: r.get::<_, i64>(3)? as u64,
                })
            })?
            .collect();
        rows
    }

    // ---------- Limites par application ----------

    /// FR — Toutes les limites enregistrées.
    /// EN — Every stored limit.
    pub fn app_limits(&self) -> rusqlite::Result<Vec<AppLimitRow>> {
        let mut statement = self.conn.prepare(
            "SELECT app, enabled, down_bytes_per_sec, up_bytes_per_sec, daily_quota_bytes,
                    monthly_quota_bytes, unblocked_day, unblocked_month
             FROM app_limits ORDER BY app COLLATE NOCASE",
        )?;
        let rows = statement
            .query_map([], |r| {
                Ok(AppLimitRow {
                    app: r.get(0)?,
                    enabled: r.get(1)?,
                    down_bytes_per_sec: r.get::<_, Option<i64>>(2)?.map(|v| v as u64),
                    up_bytes_per_sec: r.get::<_, Option<i64>>(3)?.map(|v| v as u64),
                    daily_quota_bytes: r.get::<_, Option<i64>>(4)?.map(|v| v as u64),
                    monthly_quota_bytes: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
                    unblocked_day: r.get(6)?,
                    unblocked_month: r.get(7)?,
                })
            })?
            .collect();
        rows
    }

    /// FR — Crée ou remplace les limites d'une application, sans toucher à un déblocage en cours.
    /// EN — Creates or replaces the limits of an application, keeping any current unblock.
    pub fn save_app_limit(&self, limit: &AppLimitRow) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO app_limits(app, enabled, down_bytes_per_sec, up_bytes_per_sec,
                                    daily_quota_bytes, monthly_quota_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(app) DO UPDATE SET enabled = excluded.enabled,
               down_bytes_per_sec = excluded.down_bytes_per_sec,
               up_bytes_per_sec = excluded.up_bytes_per_sec,
               daily_quota_bytes = excluded.daily_quota_bytes,
               monthly_quota_bytes = excluded.monthly_quota_bytes",
            params![
                limit.app,
                limit.enabled,
                limit.down_bytes_per_sec.map(|v| v as i64),
                limit.up_bytes_per_sec.map(|v| v as i64),
                limit.daily_quota_bytes.map(|v| v as i64),
                limit.monthly_quota_bytes.map(|v| v as i64)
            ],
        )?;
        Ok(())
    }

    /// FR — Retire les limites d'une application.
    /// EN — Removes the limits of an application.
    pub fn delete_app_limit(&self, app: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM app_limits WHERE app = ?1", [app])?;
        Ok(())
    }

    /// FR — Lève le blocage de la période en cours (jour et mois).
    /// EN — Lifts the block for the current period (day and month).
    pub fn unblock_app(&self, app: &str) -> rusqlite::Result<()> {
        let day = today();
        self.conn.execute(
            "UPDATE app_limits SET unblocked_day = ?2, unblocked_month = ?3 WHERE app = ?1",
            params![app, day, &day[..7]],
        )?;
        Ok(())
    }

    /// FR — Consommation d'une application tous réseaux confondus, jour et mois, table temporaire comprise.
    /// EN — Usage of an application across all networks, day and month, staging table included.
    pub fn app_quota_usage(&self, app: &str) -> (u64, u64) {
        let (day, _, month_start) = period_bounds();
        let sum = |from: &str| -> u64 {
            self.conn
                .query_row(
                    "SELECT COALESCE(SUM(rx + tx), 0) FROM (
                       SELECT rx, tx FROM app_usage WHERE app = ?1 AND day >= ?2
                       UNION ALL
                       SELECT rx, tx FROM usage_samples WHERE app = ?1 AND day >= ?2
                     )",
                    params![app, from],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0) as u64
        };
        (sum(&day), sum(&month_start))
    }

    // ---------- Applications exclues des totaux ----------

    /// FR — Choix enregistrés pour les applications signalées.
    /// EN — Stored choices for reported applications.
    pub fn app_accounting(&self) -> rusqlite::Result<HashMap<String, AccountingMode>> {
        let mut statement = self.conn.prepare("SELECT app, mode FROM app_accounting")?;
        let rows = statement.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut choices = HashMap::new();
        for row in rows {
            let (app, mode) = row?;
            if let Some(mode) = AccountingMode::from_db(&mode) {
                choices.insert(app, mode);
            }
        }
        Ok(choices)
    }

    /// FR — Enregistre le choix fait pour une application.
    /// EN — Stores the choice made for an application.
    pub fn set_app_accounting(&self, app: &str, mode: AccountingMode, now: i64) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO app_accounting(app, mode, decided_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(app) DO UPDATE SET mode = excluded.mode, decided_at = excluded.decided_at",
            params![app, mode.as_db(), now],
        )?;
        Ok(())
    }

    // ---------- Pairs ----------

    pub fn save_peer(&self, p: &PeerRow) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT INTO peers(device_id, device_name, os, network_id, last_seen, payload)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(device_id) DO UPDATE SET device_name = excluded.device_name,
               os = excluded.os, network_id = excluded.network_id,
               last_seen = excluded.last_seen, payload = excluded.payload",
            params![p.device_id, p.device_name, p.os, p.network_id, p.last_seen, p.payload],
        )?;
        Ok(())
    }

    pub fn peers(&self) -> rusqlite::Result<Vec<PeerRow>> {
        let mut st = self.conn.prepare(
            "SELECT device_id, device_name, os, network_id, last_seen, payload
             FROM peers ORDER BY last_seen DESC",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(PeerRow {
                    device_id: r.get(0)?,
                    device_name: r.get(1)?,
                    os: r.get(2)?,
                    network_id: r.get(3)?,
                    last_seen: r.get(4)?,
                    payload: r.get(5)?,
                })
            })?
            .collect();
        rows
    }

    pub fn forget_peer(&self, device_id: &str) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM peers WHERE device_id = ?1", [device_id])?;
        self.conn.execute("DELETE FROM device_person WHERE device_id = ?1", [device_id])?;
        Ok(())
    }

    // ---------- Personnes et regroupement ----------

    pub fn persons(&self) -> rusqlite::Result<Vec<Person>> {
        let mut st = self.conn.prepare("SELECT id, name FROM persons ORDER BY name COLLATE NOCASE")?;
        let rows = st
            .query_map([], |r| Ok(Person { id: r.get(0)?, name: r.get(1)? }))?
            .collect();
        rows
    }

    pub fn create_person(&self, name: &str) -> rusqlite::Result<i64> {
        self.conn.execute("INSERT INTO persons(name) VALUES (?1)", [name])?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn rename_person(&self, id: i64, name: &str) -> rusqlite::Result<()> {
        self.conn.execute("UPDATE persons SET name = ?2 WHERE id = ?1", params![id, name])?;
        Ok(())
    }

    pub fn delete_person(&self, id: i64) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM device_person WHERE person_id = ?1", [id])?;
        self.conn.execute("DELETE FROM persons WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn assign_device(&self, device_id: &str, person_id: Option<i64>) -> rusqlite::Result<()> {
        match person_id {
            Some(pid) => self.conn.execute(
                "INSERT INTO device_person(device_id, person_id) VALUES (?1, ?2)
                 ON CONFLICT(device_id) DO UPDATE SET person_id = excluded.person_id",
                params![device_id, pid],
            )?,
            None => self
                .conn
                .execute("DELETE FROM device_person WHERE device_id = ?1", [device_id])?,
        };
        Ok(())
    }

    pub fn device_persons(&self) -> rusqlite::Result<HashMap<String, i64>> {
        let mut st = self.conn.prepare("SELECT device_id, person_id FROM device_person")?;
        let rows = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<rusqlite::Result<HashMap<_, _>>>();
        rows
    }
}

/// FR — Enregistre un réseau. Le nom suit la détection tant que l'utilisateur ne l'a pas
///      changé, et un nom générique (« Réseau … ») ne remplace jamais un vrai nom.
/// EN — Stores a network. The name follows detection as long as the user did not change it,
///      and a generic name ("Réseau …") never replaces a real one.
fn upsert_network(conn: &Connection, n: &NetworkInfo, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO networks(id, name, ssid, kind, gateway_ip, first_seen, last_seen)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
         ON CONFLICT(id) DO UPDATE SET
            name = CASE WHEN (networks.name = COALESCE(networks.ssid, '') OR networks.name LIKE 'Réseau %')
                             AND excluded.name NOT LIKE 'Réseau %'
                        THEN excluded.name ELSE networks.name END,
            ssid = COALESCE(excluded.ssid, networks.ssid),
            kind = excluded.kind,
            gateway_ip = COALESCE(excluded.gateway_ip, networks.gateway_ip),
            last_seen = excluded.last_seen",
        params![n.id, n.name, n.ssid, n.kind, n.gateway_ip, now],
    )?;
    Ok(())
}

/// FR — Fusionne le réseau `from` dans `into` : consommation, sessions, alias et quotas.
///      Un nom choisi par l'utilisateur sur l'un des deux est gardé.
/// EN — Merges network `from` into `into`: usage, sessions, aliases and quotas. A name chosen
///      by the user on either one is kept.
fn merge_network(conn: &Connection, from: &str, into: &str) -> rusqlite::Result<()> {
    for (table, key) in [
        ("usage_daily", "day"),
        ("usage_hourly", "day, hour"),
        ("app_usage", "day, app"),
        ("process_usage", "day, app, process"),
    ] {
        conn.execute(
            &format!(
                "INSERT INTO {table}(network_id, {key}, rx, tx)
                 SELECT ?2, {key}, rx, tx FROM {table} WHERE network_id = ?1
                 ON CONFLICT(network_id, {key}) DO UPDATE SET rx = rx + excluded.rx, tx = tx + excluded.tx"
            ),
            params![from, into],
        )?;
        conn.execute(&format!("DELETE FROM {table} WHERE network_id = ?1"), [from])?;
    }
    for table in ["sessions", "usage_samples", "network_aliases"] {
        conn.execute(&format!("UPDATE {table} SET network_id = ?2 WHERE network_id = ?1"), params![from, into])?;
    }
    conn.execute(
        "UPDATE networks SET
            name = CASE WHEN (networks.name = COALESCE(networks.ssid, '') OR networks.name LIKE 'Réseau %')
                             AND old.name <> COALESCE(old.ssid, '') AND old.name NOT LIKE 'Réseau %'
                        THEN old.name ELSE networks.name END,
            ssid = COALESCE(networks.ssid, old.ssid),
            gateway_ip = COALESCE(networks.gateway_ip, old.gateway_ip),
            first_seen = MIN(networks.first_seen, old.first_seen),
            last_seen = MAX(networks.last_seen, old.last_seen),
            daily_quota_mb = COALESCE(networks.daily_quota_mb, old.daily_quota_mb),
            monthly_quota_mb = COALESCE(networks.monthly_quota_mb, old.monthly_quota_mb)
         FROM (SELECT * FROM networks WHERE id = ?1) AS old
         WHERE networks.id = ?2",
        params![from, into],
    )?;
    conn.execute("DELETE FROM networks WHERE id = ?1", [from])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_db() -> Db {
        let path = std::env::temp_dir().join(format!("lanpulse-test-{}.sqlite", uuid::Uuid::new_v4()));
        Db::open(&path).unwrap()
    }

    fn batch(network_id: &str, session_id: Option<i64>, rx: u64) -> SampleBatch<'_> {
        let mut processes = HashMap::new();
        processes.insert(("Chrome".to_string(), "Chrome Helper".to_string()), Bytes { rx, tx: 1 });
        SampleBatch { network_id, session_id, total: Bytes { rx, tx: 1 }, processes }
    }

    #[test]
    fn compaction_moves_samples_once_and_empties_the_staging_table() {
        let mut db = test_db();
        let session = db.open_session("net", 1).unwrap();
        db.store_samples(&batch("net", Some(session), 100)).unwrap();
        db.store_samples(&batch("net", Some(session), 50)).unwrap();
        // Avant compilation, les totaux voient déjà la table temporaire.
        assert_eq!(db.period_totals("net").day.rx, 150);
        assert_eq!(db.last_session("net").rx, 150);
        assert_eq!(db.app_quota_usage("Chrome").0, 152);

        db.compact_samples(2).unwrap();
        db.compact_samples(3).unwrap();
        let staged: i64 = db.conn.query_row("SELECT COUNT(*) FROM usage_samples", [], |r| r.get(0)).unwrap();
        assert_eq!(staged, 0);
        assert_eq!(db.period_totals("net").day.rx, 150);
        assert_eq!(db.last_session("net").rx, 150);
        assert_eq!(db.app_quota_usage("Chrome").0, 152);
        assert_eq!(db.app_usage(Some("net"), "day").unwrap()[0].rx, 150);
        let process = &db.process_usage(Some("net"), "day").unwrap()[0];
        assert_eq!((process.app.as_str(), process.process.as_str(), process.rx), ("Chrome", "Chrome Helper", 150));
        assert_eq!(db.hourly_history(Some("net"), 1).unwrap()[0].rx, 150);
    }

    #[test]
    fn restart_recovers_samples_left_by_a_crash() {
        let path = std::env::temp_dir().join(format!("lanpulse-test-{}.sqlite", uuid::Uuid::new_v4()));
        {
            let mut db = Db::open(&path).unwrap();
            let session = db.open_session("net", 1).unwrap();
            db.store_samples(&batch("net", Some(session), 700)).unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.conn.query_row("SELECT SUM(rx) FROM usage_daily", [], |r| r.get::<_, i64>(0)).unwrap(), 700);
        assert_eq!(db.last_session("net").rx, 700);
        assert!(db.last_session("net").until.is_some());
    }

    #[test]
    fn empty_slices_write_nothing() {
        let mut db = test_db();
        db.store_samples(&SampleBatch { network_id: "net", ..Default::default() }).unwrap();
        let staged: i64 = db.conn.query_row("SELECT COUNT(*) FROM usage_samples", [], |r| r.get(0)).unwrap();
        assert_eq!(staged, 0);
    }

    #[test]
    fn limit_keeps_its_unblock_when_edited_and_can_be_removed() {
        let db = test_db();
        let mut limit = AppLimitRow {
            app: "Chrome".into(),
            enabled: true,
            down_bytes_per_sec: Some(1024),
            up_bytes_per_sec: None,
            daily_quota_bytes: Some(100),
            monthly_quota_bytes: None,
            unblocked_day: None,
            unblocked_month: None,
        };
        db.save_app_limit(&limit).unwrap();
        db.unblock_app("Chrome").unwrap();
        limit.down_bytes_per_sec = Some(2048);
        db.save_app_limit(&limit).unwrap();
        let stored = &db.app_limits().unwrap()[0];
        assert_eq!(stored.down_bytes_per_sec, Some(2048));
        assert_eq!(stored.unblocked_day.as_deref(), Some(today().as_str()));
        db.delete_app_limit("Chrome").unwrap();
        assert!(db.app_limits().unwrap().is_empty());
    }

    fn detected(ssid: Option<&str>, mac: &str) -> NetworkInfo {
        let link_id = format!("gw-{}", mac.replace(':', ""));
        NetworkInfo {
            id: link_id.clone(),
            link_id,
            name: ssid.map_or_else(|| "Réseau 10.0.0.1".to_string(), str::to_string),
            ssid: ssid.map(str::to_string),
            kind: "wifi".into(),
            interface: "en0".into(),
            local_ipv4: None,
            broadcast_ipv4: None,
            gateway_ip: Some("10.0.0.1".into()),
            gateway_mac: Some(mac.into()),
            tether_name: None,
        }
    }

    fn resolved(db: &mut Db, mut network: NetworkInfo, now: i64) -> (String, Vec<String>) {
        let merged = db.resolve_network(&mut network, now).unwrap();
        (network.id, merged)
    }

    #[test]
    fn a_hotspot_that_changes_its_address_stays_one_network() {
        let mut db = test_db();
        let (first, _) = resolved(&mut db, detected(Some("Pixel"), "3a:00:00:00:00:01"), 1);
        db.store_samples(&batch(&first, None, 100)).unwrap();
        let (second, _) = resolved(&mut db, detected(Some("Pixel"), "4e:00:00:00:00:02"), 2);
        assert_eq!(first, second);
        // L'annonce d'une autre machine, encore faite avec l'ancienne adresse, désigne le même réseau.
        assert_eq!(db.network_for_alias("gw-3a0000000001").as_deref(), Some(first.as_str()));
        assert_eq!(db.networks().unwrap().len(), 1);
        assert_eq!(db.period_totals(&first).day.rx, 100);
    }

    #[test]
    fn a_name_read_late_absorbs_the_network_seen_without_it() {
        let mut db = test_db();
        let (known, _) = resolved(&mut db, detected(Some("Maison"), "00:11:22:33:44:55"), 1);
        // Nouvelle adresse et nom Wi-Fi pas encore lisible : réseau provisoire.
        let (provisional, _) = resolved(&mut db, detected(None, "5a:00:00:00:00:09"), 2);
        assert_ne!(known, provisional);
        let session = db.open_session(&provisional, 2).unwrap();
        db.store_samples(&batch(&provisional, Some(session), 40)).unwrap();
        db.compact_samples(3).unwrap();

        let (merged_into, merged) = resolved(&mut db, detected(Some("Maison"), "5a:00:00:00:00:09"), 4);
        assert_eq!((merged_into.as_str(), merged), (known.as_str(), vec![provisional.clone()]));
        let networks = db.networks().unwrap();
        assert_eq!(networks.len(), 1);
        assert_eq!((networks[0].name.as_str(), networks[0].sessions), ("Maison", 1));
        assert_eq!(db.period_totals(&known).day.rx, 40);
        assert_eq!(db.app_usage(Some(&known), "day").unwrap()[0].rx, 40);
    }

    #[test]
    fn a_chosen_name_is_kept_and_a_generic_name_never_wins() {
        let mut db = test_db();
        let (id, _) = resolved(&mut db, detected(Some("Box-4EE9"), "00:11:22:33:44:55"), 1);
        resolved(&mut db, detected(None, "00:11:22:33:44:55"), 2);
        assert_eq!(db.networks().unwrap()[0].name, "Box-4EE9");
        db.rename_network(&id, "Bureau").unwrap();
        let mut again = detected(Some("Box-4EE9"), "00:11:22:33:44:55");
        db.resolve_network(&mut again, 3).unwrap();
        assert_eq!((again.name.as_str(), db.networks().unwrap()[0].name.as_str()), ("Bureau", "Bureau"));
    }

    #[test]
    fn opening_an_old_database_merges_networks_split_by_their_address() {
        let path = std::env::temp_dir().join(format!("lanpulse-test-{}.sqlite", uuid::Uuid::new_v4()));
        {
            let mut db = Db::open(&path).unwrap();
            db.conn.execute("DELETE FROM settings WHERE key = 'network_aliases_built'", []).unwrap();
            db.conn.execute("DELETE FROM network_aliases", []).unwrap();
            for (id, seen, quota) in [("gw-aa", 10, None), ("gw-bb", 30, None), ("ssid-Pixel", 20, Some(500))] {
                let mut network = detected(Some("Pixel"), "00:00:00:00:00:00");
                network.id = id.into();
                db.upsert_network(&network, seen).unwrap();
                db.set_quota(id, None, quota).unwrap();
                db.store_samples(&batch(id, None, 10)).unwrap();
            }
            db.upsert_network(&detected(None, "00:00:00:00:00:00"), 5).unwrap();
            db.compact_samples(40).unwrap();
            // La compilation date tous les réseaux de la même seconde : on rétablit les dates voulues.
            for (id, seen) in [("gw-aa", 10), ("gw-bb", 30), ("ssid-Pixel", 20)] {
                db.conn.execute("UPDATE networks SET last_seen = ?2 WHERE id = ?1", params![id, seen]).unwrap();
            }
        }
        let db = Db::open(&path).unwrap();
        let networks = db.networks().unwrap();
        assert_eq!(networks.len(), 2);
        let pixel = networks.iter().find(|n| n.ssid.as_deref() == Some("Pixel")).unwrap();
        assert_eq!((pixel.id.as_str(), pixel.first_seen, pixel.monthly_quota_mb), ("gw-bb", 10, Some(500)));
        assert_eq!(db.period_totals("gw-bb").day.rx, 30);
        assert_eq!(db.network_for_alias("gw-aa").as_deref(), Some("gw-bb"));
        assert!(path.with_file_name("lanpulse-before-network-merge.sqlite").exists());
        let _ = std::fs::remove_file(path.with_file_name("lanpulse-before-network-merge.sqlite"));
    }

    #[test]
    fn accounting_choice_is_stored_and_can_change() {
        let db = test_db();
        db.set_app_accounting("LocalSend", AccountingMode::Excluded, 1).unwrap();
        assert_eq!(db.app_accounting().unwrap().get("LocalSend"), Some(&AccountingMode::Excluded));
        db.set_app_accounting("LocalSend", AccountingMode::Counted, 2).unwrap();
        let choices = db.app_accounting().unwrap();
        assert_eq!((choices.len(), choices.get("LocalSend")), (1, Some(&AccountingMode::Counted)));
    }
}
