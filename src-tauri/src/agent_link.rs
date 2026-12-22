//! FR — Liaison avec l'agent système : envoie le plan de limites quand il change et récupère
//!      les mesures. L'application reste utilisable si l'agent est absent.
//! EN — Link with the system agent: sends the limits plan when it changes and fetches the
//!      measurements. The application stays usable when the agent is absent.

use lanpulse_core::protocol::{AgentReply, ClientRequest, EnforcementPlan, MAX_LINE_BYTES, PROTOCOL_VERSION};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::capture::CaptureShared;

const EXCHANGE_PERIOD: Duration = Duration::from_millis(500);
const RETRY_PERIOD: Duration = Duration::from_secs(3);

/// FR — État de l'agent présenté à l'interface.
/// EN — Agent state shown to the interface.
#[derive(Debug, Clone, Default, Serialize)]
pub struct AgentStatus {
    pub connected: bool,
    pub enforcement_error: Option<String>,
    /// FR — Ports couverts par règle ; `None` avec un ancien agent.
    /// EN — Ports covered per rule; `None` with an older agent.
    #[serde(skip)]
    pub covered_ports: Option<HashMap<u32, usize>>,
}

/// FR — Plan voulu et état de la liaison, partagés avec le moteur de limites.
/// EN — Desired plan and link state, shared with the limits engine.
#[derive(Default)]
pub struct AgentLink {
    plan: Mutex<EnforcementPlan>,
    plan_revision: AtomicU64,
    pub status: Mutex<AgentStatus>,
}

impl AgentLink {
    /// FR — Enregistre le plan voulu ; il part à l'échange suivant s'il a changé.
    /// EN — Records the desired plan; it leaves at the next exchange if it changed.
    pub fn set_plan(&self, plan: EnforcementPlan) {
        let mut current = self.plan.lock().unwrap();
        if *current != plan {
            *current = plan;
            self.plan_revision.fetch_add(1, Ordering::SeqCst);
        }
    }
}

type Channel = (Box<dyn Read + Send>, Box<dyn Write + Send>);

#[cfg(unix)]
fn connect() -> std::io::Result<Channel> {
    use lanpulse_core::protocol::UNIX_SOCKET_PATH;
    let stream = std::os::unix::net::UnixStream::connect(UNIX_SOCKET_PATH)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    Ok((Box::new(stream.try_clone()?), Box::new(stream)))
}

#[cfg(windows)]
fn connect() -> std::io::Result<Channel> {
    use lanpulse_core::protocol::WINDOWS_PIPE_NAME;
    let pipe = std::fs::OpenOptions::new().read(true).write(true).open(WINDOWS_PIPE_NAME)?;
    Ok((Box::new(pipe.try_clone()?), Box::new(pipe)))
}

fn exchange(link: &AgentLink, capture: &CaptureShared, reader: &mut impl BufRead, writer: &mut impl Write, sent_revision: &mut u64) -> std::io::Result<()> {
    let revision = link.plan_revision.load(Ordering::SeqCst);
    let plan = (revision != *sent_revision).then(|| link.plan.lock().unwrap().clone());
    let plan_sent = plan.is_some();
    let mut line = serde_json::to_vec(&ClientRequest { version: PROTOCOL_VERSION, plan })?;
    line.push(b'\n');
    writer.write_all(&line)?;
    writer.flush()?;

    let mut text = String::new();
    if reader.take(MAX_LINE_BYTES * 8).read_line(&mut text)? == 0 {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let reply: AgentReply = serde_json::from_str(&text)?;
    if reply.version != PROTOCOL_VERSION {
        return Err(std::io::Error::other("protocol version mismatch"));
    }
    let mut status = link.status.lock().unwrap();
    status.connected = true;
    if plan_sent {
        *sent_revision = revision;
    }
    // Un ancien agent ne signale une erreur qu'en réponse à un plan.
    if plan_sent || reply.rules.is_some() {
        status.enforcement_error = reply.enforcement_error;
    }
    status.covered_ports = reply.rules.map(|rules| rules.into_iter().map(|rule| (rule.id, rule.port_count)).collect());
    drop(status);
    #[cfg(not(target_os = "macos"))]
    capture.ingest(reply.usage);
    #[cfg(target_os = "macos")]
    let _ = capture;
    Ok(())
}

fn run_session(link: &AgentLink, capture: &CaptureShared) -> std::io::Result<()> {
    let (reader, mut writer) = connect()?;
    let mut reader = BufReader::new(reader);
    // À chaque connexion, l'agent repart sans plan : la révision 0 force un envoi.
    let mut sent_revision = u64::MAX;
    loop {
        exchange(link, capture, &mut reader, &mut writer, &mut sent_revision)?;
        std::thread::sleep(EXCHANGE_PERIOD);
    }
}

/// FR — Maintient la liaison avec l'agent et se reconnecte s'il redémarre.
/// EN — Keeps the link with the agent and reconnects if it restarts.
pub fn spawn(link: Arc<AgentLink>, capture: Arc<CaptureShared>) {
    std::thread::Builder::new()
        .name("agent-link".into())
        .spawn(move || loop {
            let _ = run_session(&link, &capture);
            link.status.lock().unwrap().connected = false;
            #[cfg(not(target_os = "macos"))]
            capture.set_status(false, "Service LanPulse inactif");
            std::thread::sleep(RETRY_PERIOD);
        })
        .expect("thread agent-link");
}
