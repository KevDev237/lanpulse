//! FR — Logique pure partagée entre l'application et l'agent système : protocole,
//!      regroupement des processus, quotas, génération des règles réseau.
//! EN — Pure logic shared by the application and the system agent: protocol,
//!      process grouping, quotas, network rule generation.

pub mod decode;
pub mod firewall;
pub mod lan;
pub mod limits;
pub mod nettop;
pub mod pacing;
pub mod process_tree;
pub mod protocol;
