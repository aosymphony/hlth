//! hlth — THE HEALTH OF THE AO PLATFORM (design "AO health check
//! architecture"): one answer, at any moment, to "is the platform healthy,
//! and if not, what exactly is broken".
//!
//! - [`status`] — pass · warn · fail and the status functions (thresholds → status)
//! - [`check`] — one check's result and the `application/health+json` answer, the roll-up
//! - [`config`] — the estate's `hlth.yaml` (what is checked) and the thresholds (`hlth.env`, cfgs settings)
//! - [`exec`] — how a probe reaches the world (a command with a limit, a connect, a GET)
//! - [`probes`] — the probe kinds: port, unit, request, disk, certificate, secret, backup, token
//! - [`netprobes`] — the network probe kinds: icmp (echo), dns (one question over UDP, DNSSEC flag), grpc (the gRPC health protocol)
//! - [`plugins`] — plugin checks: the Nagios plugin contract (exit 0–3, first line, perfdata), off by default, allow-listed by place
//! - [`adapters`] — native signals translated: node, Ceph, pg_auto_failover, Keycloak,
//!   Pomerium + HAProxy, Wiki.js, the AO GUI daemons
//! - [`blk`] — the node's drives: SMART / NVMe health and multipath paths through the kit's read-only helper
//! - [`hsm`] — the node's PKCS#11 token (HSM): there, its label and keys, its PIN not low or locked, through the kit's read-only helper
//! - [`ibsm`] — the InfiniBand subnet manager the node's active InfiniBand ports see, through the kit's read-only helper
//! - [`reading`] — a root-only reading without privilege for the reader: the node's published readings (/run/ao-read), else root, else `sudo -n`
//! - [`downtime`] — scheduled downtimes (hlth.yaml's, moni's maintenance windows): shown, not counted, not alerted
//! - [`deps`] — dependencies that suppress: a child of a failing parent is unreachable, its alert held
//! - [`hold`] — hold against flapping (2 runs to fail, 3 to recover)
//! - [`allow`] — known and accepted (the allow-list per estate)
//! - [`events`] — a published change as an event through ntfr to Alertmanager
//! - [`model`] — the roll-up model check → component → service → offer → estate, derived
//! - [`providers`] — provider health: the providers registered with prvd, by class › subclass › provider
//! - [`report`] — the transition ledger and the reporting per scope (availability, failures, MTTR)
//! - [`journey`] — the synthetic login journey (HAProxy → Pomerium → Keycloak → GUI)
//! - [`journeys`] — declared multi-step journeys: steps, forms, expected text and code, time per hop
//! - [`estate`] — the estate-wide files: this node's digests against its peers' (drift = warn)
//! - [`metrics`] — the check states as OpenMetrics series (`/metrics`)
//! - [`statuspage`] — the read-only status page (`/status`): offers by title, no internal names, off by default
//! - [`agent`] — the agent: the probe loop, the peers, the state now, the HTTP answers

pub mod actions;
pub mod adapters;
/// A node that takes no new work, or nears that limit, is told.
pub mod admission;
pub mod agent;
pub mod allow;
pub mod blk;
pub mod hsm;
pub mod ibsm;
pub mod check;
pub mod config;
pub mod estate;
pub mod estates;
/// Scheduled downtimes: hlth.yaml's and moni's maintenance windows.
pub mod downtime;
/// Dependencies that suppress: a child of a failing parent is unreachable.
pub mod deps;
/// The node's fitness for new work and the admission document (fndn-hostread).
pub mod fitness;
pub mod events;
pub mod exec;
pub mod hold;
pub mod journey;
/// Declared multi-step journeys: steps, expected text, timing per hop.
pub mod journeys;
/// The check states as metrics (OpenMetrics, `/metrics`).
pub mod metrics;
pub mod model;
/// The network probe kinds: icmp, dns, grpc.
pub mod netprobes;
/// Plugin checks: a program in the Nagios plugin contract, off by default, allow-listed by place.
pub mod otlp;
pub mod plugins;
pub mod probes;
pub mod reading;
pub mod providers;
pub mod report;
pub mod standing;
/// The services that run on several nodes, and how their nodes belong together.
pub mod service_groups;
/// A service started, stopped or restarted by a person, on this node or on another one.
pub mod service_act;
/// The read-only status page: offers by title, no internal names, off by default.
pub mod statuspage;
pub mod status;
#[cfg(test)]
mod prim_accounts_diff;
#[cfg(test)]
pub(crate) mod testnet;

pub use check::{Answer, Check};
pub use status::Status;
