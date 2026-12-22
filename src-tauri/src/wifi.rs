//! Détection du réseau courant : interface par défaut, passerelle, SSID Wi-Fi.
//!
//! FR — Un réseau se reconnaît à plusieurs indices, ses alias : son nom Wi-Fi, l'adresse MAC
//!      de sa passerelle, et pour un partage de connexion par USB le nom du téléphone. La base
//!      rattache ces alias à un seul réseau (`Db::resolve_network`) : un téléphone qui change
//!      d'adresse MAC à chaque partage reste le même réseau. Les autres machines reçoivent
//!      `link_id`, construit comme avant à partir de la passerelle.
//! EN — A network is recognised by several clues, its aliases: its Wi-Fi name, the MAC address
//!      of its gateway, and for USB tethering the phone name. The database maps these aliases
//!      to a single network (`Db::resolve_network`): a phone that changes its MAC address at
//!      each tethering stays the same network. Other machines receive `link_id`, built as
//!      before from the gateway.

use serde::Serialize;
use std::process::Command;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NetworkInfo {
    /// FR — Identifiant du réseau dans la base, fixé par `Db::resolve_network`.
    /// EN — Network identifier in the database, set by `Db::resolve_network`.
    pub id: String,
    /// FR — Identifiant annoncé aux autres machines : le même pour toutes celles du réseau.
    /// EN — Identifier announced to the other machines: the same for all of them on the network.
    pub link_id: String,
    /// Nom lisible (SSID si disponible).
    pub name: String,
    pub ssid: Option<String>,
    pub kind: String, // "wifi" | "ethernet" | "autre"
    pub interface: String,
    pub local_ipv4: Option<String>,
    pub broadcast_ipv4: Option<String>,
    pub gateway_ip: Option<String>,
    pub gateway_mac: Option<String>,
    /// FR — Nom de l'appareil qui partage sa connexion par USB, quand il est reconnu.
    /// EN — Name of the device sharing its connection over USB, when recognised.
    #[serde(skip)]
    pub tether_name: Option<String>,
}

impl NetworkInfo {
    /// FR — Indices qui désignent ce réseau, du plus sûr au moins sûr.
    /// EN — Clues designating this network, from the most to the least reliable.
    pub fn aliases(&self) -> Vec<String> {
        let mut aliases = Vec::new();
        if let Some(ssid) = &self.ssid {
            aliases.push(format!("ssid-{ssid}"));
        }
        if let Some(mac) = &self.gateway_mac {
            aliases.push(format!("gw-{}", mac.replace(':', "")));
        }
        if let Some(name) = &self.tether_name {
            aliases.push(format!("tether-{name}"));
        }
        if !aliases.contains(&self.link_id) {
            aliases.push(self.link_id.clone());
        }
        aliases
    }
}

/// FR — Vrai pour une adresse MAC choisie par l'appareil (bit « administré localement ») :
///      les téléphones en tirent une nouvelle à chaque partage de connexion.
/// EN — True for a MAC address chosen by the device ("locally administered" bit): phones
///      draw a new one at each tethering.
fn is_random_mac(mac: &netdev::MacAddr) -> bool {
    mac.octets()[0] & 0x02 != 0
}

/// FR — Nom d'un téléphone qui partage sa connexion par USB : l'interface a une adresse tirée
///      au hasard, la passerelle aussi (ou pas encore connue), et le système nomme l'interface
///      d'après l'appareil (« Pixel 7 Pro », « iPhone »). Les adaptateurs génériques sont ignorés.
/// EN — Name of a phone sharing its connection over USB: the interface has a random address,
///      so does the gateway (or it is not known yet), and the system names the interface after
///      the device ("Pixel 7 Pro", "iPhone"). Generic adapters are ignored.
fn tether_name(iface: &netdev::Interface, kind: &str) -> Option<String> {
    let gateway_mac = iface.gateway.as_ref().map(|gateway| gateway.mac_addr)?;
    let gateway_random = gateway_mac == netdev::MacAddr::zero() || is_random_mac(&gateway_mac);
    if kind == "wifi" || !gateway_random || !iface.mac_addr.is_some_and(|mac| is_random_mac(&mac)) {
        return None;
    }
    let name = iface.friendly_name.as_deref()?.trim();
    let generic = ["ethernet", "lan", "thunderbolt", "usb 10/100", "adapter", "bridge"];
    let lower = name.to_lowercase();
    (!name.is_empty() && name != iface.name && !generic.iter().any(|word| lower.contains(word))).then(|| name.to_string())
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let mut c = Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

fn clean_ssid(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() || s.eq_ignore_ascii_case("<redacted>") || s.contains("not associated") {
        None
    } else {
        Some(s.to_string())
    }
}

#[cfg(target_os = "linux")]
fn current_ssid(_iface: &str) -> Option<String> {
    if let Some(out) = run("nmcli", &["-t", "-f", "ACTIVE,SSID", "dev", "wifi"]) {
        for line in out.lines() {
            if let Some(rest) = line.strip_prefix("yes:").or_else(|| line.strip_prefix("oui:")) {
                if let Some(s) = clean_ssid(&rest.replace("\\:", ":")) {
                    return Some(s);
                }
            }
        }
    }
    run("iwgetid", &["-r"]).and_then(|s| clean_ssid(&s))
}

#[cfg(target_os = "macos")]
fn current_ssid(iface: &str) -> Option<String> {
    if let Some(out) = run("ipconfig", &["getsummary", iface]) {
        for line in out.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("SSID :") {
                if let Some(s) = clean_ssid(rest) {
                    return Some(s);
                }
            }
        }
    }
    run("networksetup", &["-getairportnetwork", iface]).and_then(|out| {
        out.split_once(':').and_then(|(_, s)| clean_ssid(s))
    })
}

#[cfg(target_os = "windows")]
fn current_ssid(_iface: &str) -> Option<String> {
    let out = run("netsh", &["wlan", "show", "interfaces"])?;
    for line in out.lines() {
        let t = line.trim();
        if t.starts_with("SSID") && !t.starts_with("BSSID") {
            if let Some((_, v)) = t.split_once(':') {
                if let Some(s) = clean_ssid(v) {
                    return Some(s);
                }
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn current_ssid(_iface: &str) -> Option<String> {
    None
}

pub fn detect() -> Option<NetworkInfo> {
    let iface = netdev::get_default_interface().ok()?;
    let ssid = current_ssid(&iface.name);

    let kind = match iface.if_type {
        netdev::interface::InterfaceType::Wireless80211 => "wifi",
        netdev::interface::InterfaceType::Ethernet => {
            if ssid.is_some() { "wifi" } else { "ethernet" }
        }
        _ => {
            if ssid.is_some() { "wifi" } else { "autre" }
        }
    }
    .to_string();

    let v4 = iface.ipv4.first();
    let local_ipv4 = v4.map(|n| n.addr().to_string());
    let broadcast_ipv4 = v4.map(|n| n.broadcast().to_string());

    let (gateway_ip, gateway_mac) = match &iface.gateway {
        Some(gw) => {
            let mac = gw.mac_addr.to_string().to_lowercase();
            let mac = if mac == "00:00:00:00:00:00" { None } else { Some(mac) };
            (gw.ipv4.first().map(|ip| ip.to_string()), mac)
        }
        None => (None, None),
    };

    let tether_name = tether_name(&iface, &kind);
    let link_id = if let Some(m) = &gateway_mac {
        format!("gw-{}", m.replace(':', ""))
    } else if let Some(s) = &ssid {
        format!("ssid-{s}")
    } else {
        format!(
            "if-{}-{}",
            iface.name,
            gateway_ip.clone().unwrap_or_else(|| "sans-passerelle".into())
        )
    };

    let name = match (&ssid, kind.as_str()) {
        (Some(s), _) => s.clone(),
        (None, _) if tether_name.is_some() => tether_name.clone().unwrap_or_default(),
        (None, "ethernet") => format!(
            "Réseau filaire ({})",
            gateway_ip.clone().unwrap_or_else(|| iface.name.clone())
        ),
        _ => format!(
            "Réseau {}",
            gateway_ip.clone().unwrap_or_else(|| iface.name.clone())
        ),
    };

    Some(NetworkInfo {
        id: link_id.clone(),
        link_id,
        name,
        ssid,
        kind,
        interface: iface.name,
        local_ipv4,
        broadcast_ipv4,
        gateway_ip,
        gateway_mac,
        tether_name,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "dépend du réseau de la machine"]
    fn report_current_network() {
        println!("{:?}", super::detect());
    }
}
