//! `aoex hlth` — THE HEALTH OF THE AO PLATFORM (family hlth).
//!
//! - `aoex hlth status [--url URL] [--node true] [--output json]` — the estate's
//!   health as the agent sees it: estate → node → component → check, each
//!   with its status, reason and since when (the agent's `/health/merged`;
//!   `--node true` its own `/health`); without an agent the state it left.
//! - `aoex hlth check [--class C] [--component C] [--output json]` — the probes
//!   run now, here, once: no hold, no events, nothing written.
//! - `aoex hlth explain [--check KEY] [--url URL] [--output json]` — a fail walked
//!   down to the probe and its output (default: the estate's reason).
//! - `aoex hlth status|check|explain --scope ao|provider|all` — AO health
//!   (the platform) and provider health (the providers registered with
//!   prvd, class › subclass › provider), each its own tree and verdict.
//! - `aoex hlth report [--scope S] [--window 30d] [--output json]` — availability,
//!   failures and MTTR per scope and per service / class (the ledger).
//! - `aoex hlth list estates [--output json]` — the estates `hlth.yaml`
//!   names, each as its own status page says it stands, in one view.
//! - `aoex hlth show hsm [--pkcs11-module M] [--token-label L] [--key-label K]… [--output text|json]`
//!   — the node's PKCS#11 tokens (HSMs) read without a PIN, judged when an
//!   expectation is given (the helper ao-hsm-read publishes it for the agent).
//! - `aoex hlth start|stop|restart service --service S [--node N|all] [--reason R]`
//!   — a service by hand, on this node or on another one; a stop lasts.
//! - `aoex hlth serve [--listen ADDR] [--once true]` — the agent itself (unit
//!   ao-hlth): the probe loop and the health+json answers.
//!
//! Exit (status, check): 0 pass · 1 warn · 2 fail · 3 no answer.

mod act;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use hlth_lib::agent::{self, Agent, State};
use hlth_lib::allow::AllowList;
use hlth_lib::check::{rollup, Answer, Check};
use hlth_lib::config::{Config, Cost, Roots, Thresholds, DEFAULT_PORT};
use hlth_lib::providers::{self as pv, Scope};
use hlth_lib::{exec, model, report, Status};
use serde_json::{json, Value};

/// The family's message catalog (HLTH<NNNN><severity>).
const MESSAGES: &str = include_str!("../../specs/msgs/messages.yaml");

/// The health of the AO platform: an agent on every node runs independent
/// probes and adapters (node, Ceph, the PostgreSQL formations,
/// Keycloak, Pomerium + HAProxy, Wiki.js, the GUI daemons, certificates,
/// secrets, backups, tokens), holds every check against flapping, checks
/// the other nodes and raises each change through ntfr to Alertmanager.
/// `status` shows the estate, `check` probes now, `explain` walks a fail
/// down to its probe, `serve` is the agent.
#[derive(Parser)]
#[command(name = "aoex-hlth", bin_name = "aoex hlth", version, disable_help_subcommand = true)]
struct Cli {
    #[command(subcommand)]
    command: Top,
}

#[derive(Clone, Copy, ValueEnum)]
enum Class {
    All,
    Cheap,
    Request,
    Hourly,
}

/// The scope of the health model: AO's own platform, the providers, both.
#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    All,
    Ao,
    Provider,
}

impl ScopeArg {
    fn scope(self) -> Option<Scope> {
        match self {
            ScopeArg::All => None,
            ScopeArg::Ao => Some(Scope::Ao),
            ScopeArg::Provider => Some(Scope::Provider),
        }
    }
}

/// What `show` writes on stdout.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Output {
    Text,
    Json,
}

/// What `show` reads.
#[derive(Subcommand)]
enum ShowWhat {
    /// The node's PKCS#11 tokens (HSMs, smart cards), read without a PIN, and the findings against an expectation.
    ///
    /// Loads the PKCS#11 module (`--pkcs11-module`: a path, or the kind
    /// `nitrokey` = OpenSC's opensc-pkcs11.so, `yubihsm`, `softhsm`) and
    /// shows every slot, the token in it (label, manufacturer, model,
    /// serial, firmware), its user and SO PIN retry state from the token
    /// flags (ok · count-low: a wrong PIN since the last good login ·
    /// final-try · locked), its mechanisms and its public objects. A
    /// read-only session, never logged in: no PIN is asked and no try is
    /// spent. The findings judge the facts: the module answers, the token
    /// `--token-label` is there (empty: any), every `--key-label` object is
    /// on it, the user PIN neither low (warn) nor on its final try or locked
    /// (fail). The node kit's helper ao-hsm-read runs `show hsm --output
    /// json` as root and publishes it for the agent's check `hsm` (pcscd
    /// lets only root or an active session at the reader). Exit 0 ok,
    /// 1 warn, 2 fail.
    #[command(after_long_help = "Examples:\n  aoex hlth show hsm\n  aoex hlth show hsm --token-label ao-unseal --key-label ao-openbao-unseal\n  aoex hlth show hsm --pkcs11-module softhsm --output json")]
    Hsm {
        /// The PKCS#11 module: a path, or nitrokey (OpenSC) | yubihsm | softhsm.
        #[arg(long = "pkcs11-module", value_name = "PKCS11_MODULE", default_value = "nitrokey")]
        pkcs11_module: String,
        /// The token that must be there, by its label as the module shows it; empty = any initialised token.
        #[arg(long = "token-label", value_name = "TOKEN_LABEL", default_value = "")]
        token_label: String,
        /// An object that must be on the token (its public key or certificate), by label; repeat the flag for more.
        #[arg(long = "key-label", value_name = "KEY_LABEL")]
        key_label: Vec<String>,
        /// What is written on stdout: text | json.
        #[arg(long, value_enum, value_name = "OUTPUT", default_value = "text")]
        output: Output,
    },
}

/// What `list` lists.
#[derive(Subcommand)]
enum ListWhat {
    /// Several estates in one view: each one's state and the offers that do not run, as its own status page says.
    ///
    /// The estates are those hlth.yaml names under `estates` (name, url and,
    /// where needed, ca_file and a token). All are asked at once, read only.
    /// One that does not answer, or answers something else, is "not known"
    /// with the reason, never up and never down. Exit 0 every estate is
    /// operational; 1 one is degraded or not known; 2 one has an outage; 3
    /// hlth.yaml names no estate or cannot be read.
    #[command(after_long_help = "Examples:\n  aoex hlth list estates\n  aoex hlth list estates --output json")]
    Estates {
        /// How long an estate may take, in seconds (1–60).
        #[arg(long, value_name = "TIMEOUT", default_value_t = 10, value_parser = clap::value_parser!(u64).range(1..=60))]
        timeout: u64,
        /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
        #[arg(value_hint = clap::ValueHint::AnyPath, long, value_name = "CONFIG", default_value = "")]
        config: String,
        /// What is written on stdout: text | json.
        #[arg(long, value_enum, value_name = "OUTPUT", default_value = "text")]
        output: Output,
    },
    /// The services that run all the time, on one node or on several: what each is, where it runs, whether it is a cluster, how it stands.
    ///
    /// The kinds: engine (it runs work), service (people or programs use it)
    /// and helper (it belongs to its node). The cluster: in a cluster,
    /// planned, possible or not needed. The types say how the nodes of a
    /// service belong together: primary and standby (one leads, the others take over), all
    /// active (every node serves the same), one active, address moves, and
    /// separate copies (every node has its own, and they know nothing of each
    /// other). Clusters whose members vote are `aoex rftm list clusters`.
    /// The health agent of every node says what runs on it; the nodes are
    /// those of the estate's node list, the peers of hlth.yaml and this one,
    /// so every node gives the same list. A node that does not answer is "not
    /// known", never down. Nothing needs a right, no key is read. Exit 0; 3
    /// no node could be asked and this one could not be looked at.
    #[command(after_long_help = "Examples:\n  aoex hlth list service-groups\n  aoex hlth list service-groups --output json\n  aoex hlth list service-groups --timeout 5")]
    ServiceGroups {
        /// How long a node's agent may take, in seconds (1–60).
        #[arg(long, value_name = "TIMEOUT", default_value_t = 3, value_parser = clap::value_parser!(u64).range(1..=60))]
        timeout: u64,
        /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
        #[arg(value_hint = clap::ValueHint::AnyPath, long, value_name = "CONFIG", default_value = "")]
        config: String,
        /// What is written on stdout: text | json.
        #[arg(long, value_enum, value_name = "OUTPUT", default_value = "text")]
        output: Output,
    },
}

/// What every act on a service is told.
#[derive(clap::Args)]
struct ActArgs {
    /// The service, as `aoex hlth list service-groups` names it (keycloak, wikijs, aopg1).
    #[arg(long, value_name = "SERVICE", required = true)]
    service: String,
    /// The node to do it on; empty = this one, all = every node that has the service.
    #[arg(long, value_name = "NODE", default_value = "")]
    node: String,
    /// Why, in a few words: it is kept with the record, and shown wherever the service is missed. A stop and a restart need one.
    #[arg(long, value_name = "REASON", default_value = "")]
    reason: String,
    /// With --node all: the service's name once more. Every node is meant.
    #[arg(long = "confirm-service", value_name = "CONFIRM_SERVICE", default_value = "")]
    confirm_service: String,
    /// true = the warning the service has was read (a dry run shows it).
    #[arg(long = "confirm-warning", value_name = "CONFIRM_WARNING", num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, default_value_t = false)]
    confirm_warning: bool,
    /// How long a node waits until the service runs, or is stopped, in seconds (5–3600).
    #[arg(long, value_name = "TIMEOUT", default_value_t = 120, value_parser = clap::value_parser!(u64).range(5..=3600))]
    timeout: u64,
    /// true = every check is made and what would stop is said; nothing changes.
    #[arg(long = "dry-run", value_name = "DRY_RUN", num_args = 0..=1, default_missing_value = "true", action = clap::ArgAction::Set, default_value_t = false)]
    dry_run: bool,
    /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
    #[arg(value_hint = clap::ValueHint::AnyPath, long, value_name = "CONFIG", default_value = "")]
    config: String,
    /// What is written on stdout: text | json.
    #[arg(long, value_enum, value_name = "OUTPUT", default_value = "text")]
    output: Output,
}

/// What becomes of the workflow runs of the workflow engine's service.
#[derive(Clone, Copy, clap::ValueEnum)]
pub enum RunsArg {
    /// they go on to their end, nothing new starts
    Keep,
    /// they go on, and the command waits until the last one has ended
    Wait,
    /// they are ended too, in order
    End,
}

impl From<RunsArg> for hlth_lib::service_act::Runs {
    fn from(r: RunsArg) -> Self {
        match r {
            RunsArg::Keep => Self::Keep,
            RunsArg::Wait => Self::Wait,
            RunsArg::End => Self::End,
        }
    }
}

#[derive(clap::Args)]
struct DownArgs {
    #[command(flatten)]
    act: ActArgs,
    /// The workflow engine only (wfen): its runs go on (keep), are waited for without a time limit (wait), or are ended too (end). With a restart, wait and end keep the service stopped until then.
    #[arg(long, value_enum, value_name = "RUNS", default_value = "keep")]
    runs: RunsArg,
}

#[derive(Subcommand)]
enum StartWhat {
    /// Start a service again that was stopped by hand, on one node or on every one.
    ///
    /// The record of its stop is taken away, so the boot and an update start
    /// it again from now on. What systemd stopped with it starts too. Another
    /// node does it itself: its GUI daemon runs this command there. Needs the
    /// `operate-services` permission: administrators have it. Exit 0 it runs;
    /// 1 not on every node, or not in time; 2 refused.
    #[command(after_long_help = "Examples:\n  aoex hlth start service --service wikijs --node ao02\n  aoex hlth start service --service wikijs --node all")]
    Service(ActArgs),
}

#[derive(Subcommand)]
enum StopWhat {
    /// Stop a service on one node, or on every one. It stays stopped, also after an update and a reboot, until somebody starts it.
    ///
    /// The node decides with its own look and the other nodes' answers of this
    /// moment. Refused with the reason: the last node of a service that must
    /// go on, a member whose cluster would lose its majority, Ceph while it is
    /// not healthy, a primary nobody could take over from. What is not known
    /// counts as no. Which service needs what stands in hlth's catalogue
    /// (service-groups.yaml). The checks of the service say from then on who
    /// stopped it and why, and alert nobody. Needs the `operate-services`
    /// permission: administrators have it. Exit 0 stopped; 1 not on every
    /// node, or not in time; 2 refused.
    #[command(after_long_help = "Examples:\n  aoex hlth stop service --service wikijs --node ao02 --dry-run true\n  aoex hlth stop service --service wikijs --node ao02 --reason 'a new disk'\n  aoex hlth stop service --service wikijs --node all --confirm-service wikijs --reason 'the wiki moves'\n  aoex hlth stop service --service wfen --runs wait --reason 'maintenance'")]
    Service(DownArgs),
}

#[derive(Subcommand)]
enum RestartWhat {
    /// Restart a service on one node, or node by node on every one.
    ///
    /// The same must hold as for a stop: for a moment it is one. With --node
    /// all the next node is touched when the last one runs again; the first
    /// that does not come back ends it. A service that needs a majority is
    /// restarted one node at a time only. Needs the `operate-services`
    /// permission: administrators have it. Exit 0 it runs again; 1 not on
    /// every node, or not in time; 2 refused.
    #[command(after_long_help = "Examples:\n  aoex hlth restart service --service arti --node ao03 --reason 'new settings'\n  aoex hlth restart service --service wikijs --node all --confirm-service wikijs --reason 'new settings'")]
    Service(DownArgs),
}

#[derive(Subcommand)]
enum Top {
    /// The health per scope: AO health (estate → offer → service → node → check) and provider health (class › subclass › provider › check).
    ///
    /// Two scopes, each its own tree and verdict: `ao` — AO's own platform
    /// (families, daemons, the services AO runs, nodes, secrets,
    /// certificates); `provider` — every provider registered with prvd on
    /// this estate, by provider class › subclass › provider, each with its
    /// reach, TLS, login, own health signal and moni's state of its assets;
    /// `all` (default) — both trees, the exit the worse verdict.
    /// Read from the agent (`/health/merged`: this node's checks and the
    /// last answer of every other node's agent) and rolled up through the
    /// model derived from this installation's declarations (each service's
    /// rule; an offer as healthy as its worst service; the deciding check
    /// named at every level); the allow-list's accepted failures listed
    /// with their reasons. `--node true`: this node's own `/health`, node →
    /// component → check. Without an agent answering, the state the agent left in
    /// `$AO_DATA/hlth/state.json` (said on stderr). Exit 0 pass, 1 warn,
    /// 2 fail, 3 no answer and no state.
    #[command(after_long_help = "Examples:\n  aoex hlth status\n  aoex hlth status --scope provider\n  aoex hlth status --scope ao --node true --output json\n  aoex hlth status --url http://ao02:7899")]
    Status {
        /// The scope: all (both trees) | ao (AO's platform) | provider (the providers registered with prvd).
        #[arg(long, value_enum, value_name = "SCOPE", default_value = "all")]
        scope: ScopeArg,
        /// The agent (`http://<host>:<port>`).
        #[arg(long, value_name = "URL", default_value_t = format!("http://127.0.0.1:{DEFAULT_PORT}"))]
        url: String,
        /// true = this node's answer only (node → component → check), not the estate.
        #[arg(long, value_name = "NODE", action = clap::ArgAction::Set, default_value_t = false)]
        node: bool,
        /// The form of the answer: text or json (json: the health+json answer instead of the tree).
        #[arg(long = "output", value_name = "OUTPUT", default_value = "text", action = clap::ArgAction::Set, value_parser = crate::output_json())]
        json: bool,
    },
    /// Run the probes now, here, once — no hold, no events, nothing written.
    ///
    /// The estate's configuration (`$AO_HOME/config/hlth/hlth.yaml`; none:
    /// the node and the secrets inventory) and thresholds (`hlth.env`, the
    /// cfgs settings hlth.*); the allow-list applied. `--class` picks the
    /// probes by cost (cheap: units, disks, ports, quorum, secrets;
    /// request: Keycloak, Pomerium, Wiki.js, GUI daemons; hourly:
    /// certificates, backups, tokens). Exit 0 pass, 1 warn, 2 fail, 3 the
    /// configuration does not hold.
    #[command(after_long_help = "Examples:\n  aoex hlth check\n  aoex hlth check --class cheap --component ceph\n  aoex hlth check --class hourly --output json")]
    Check {
        /// The scope: all | ao (AO's platform) | provider (the providers registered with prvd).
        #[arg(long, value_enum, value_name = "SCOPE", default_value = "all")]
        scope: ScopeArg,
        /// The probes by cost: all | cheap | request | hourly.
        #[arg(long, value_enum, value_name = "CLASS", default_value = "all")]
        class: Class,
        /// Only this component's checks (`node`, `ceph`, `pg-apps`, …); empty = all.
        #[arg(long, value_name = "COMPONENT", default_value = "")]
        component: String,
        /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
        #[arg(value_hint = clap::ValueHint::AnyPath, long, value_name = "CONFIG", default_value = "")]
        config: String,
        /// The form of the answer: text or json (json: the health+json answer instead of lines).
        #[arg(long = "output", value_name = "OUTPUT", default_value = "text", action = clap::ArgAction::Set, value_parser = crate::output_json())]
        json: bool,
    },
    /// Walk a fail down to the probe and its output, per scope.
    ///
    /// AO scope: from the estate's status to the node, the component and the check
    /// that decided it, then the probe (kind and target), the measured
    /// value, the output, the probe's raw answer, since when, the hold and
    /// the allow-list. `--check` names a check (`ao02/ceph:quorum`,
    /// `ceph:quorum`), a component (`ceph`) or a node (`ao02`): every
    /// non-pass check it matches is explained (all it matches when none
    /// fails). Provider scope: from the provider verdict through the class,
    /// the subclass and the provider (`--check servicenow/prod`) to its
    /// check (`--check servicenow/prod/provider:login`) and probe. `all`
    /// (default): the AO estate's reason first, else the providers'.
    /// Exit 0, 3 when nothing matches or nothing answers.
    #[command(after_long_help = "Examples:\n  aoex hlth explain\n  aoex hlth explain --check ceph:quorum\n  aoex hlth explain --scope provider\n  aoex hlth explain --check servicenow/prod --output json")]
    Explain {
        /// The scope: all | ao | provider.
        #[arg(long, value_enum, value_name = "SCOPE", default_value = "all")]
        scope: ScopeArg,
        /// The check, component or node to explain; empty = the estate's reason.
        #[arg(long, value_name = "CHECK", default_value = "")]
        check: String,
        /// The agent (`http://<host>:<port>`).
        #[arg(long, value_name = "URL", default_value_t = format!("http://127.0.0.1:{DEFAULT_PORT}"))]
        url: String,
        /// The form of the answer: text or json.
        #[arg(long = "output", value_name = "OUTPUT", default_value = "text", action = clap::ArgAction::Set, value_parser = crate::output_json())]
        json: bool,
    },
    /// Reporting per scope: availability, failures and MTTR over a period.
    ///
    /// From the transition ledger the agent keeps (`$AO_DATA/hlth/ledger.jsonl`:
    /// every published change of a check, its scope and its group). Per
    /// scope: the availability (the share of the period without a fail —
    /// a warn is degraded but serving), the failures (changes to fail), the
    /// MTTR (fail → recovery); per AO service or provider class the same;
    /// then the failures, newest first. Read from the agent
    /// (`/health/report`); without one, from the ledger here (said on
    /// stderr). Exit 0; 3 the period does not read.
    #[command(after_long_help = "Examples:\n  aoex hlth report\n  aoex hlth report --scope provider --window 7d\n  aoex hlth report --scope ao --window 24h --output json")]
    Report {
        /// The scope: all (both) | ao | provider.
        #[arg(long, value_enum, value_name = "SCOPE", default_value = "all")]
        scope: ScopeArg,
        /// The window back from now: 90m, 24h, 7d, 2w.
        #[arg(long = "window", value_name = "WINDOW", default_value = "30d")]
        period: String,
        /// The agent (`http://<host>:<port>`).
        #[arg(long, value_name = "URL", default_value_t = format!("http://127.0.0.1:{DEFAULT_PORT}"))]
        url: String,
        /// The form of the answer: text or json.
        #[arg(long = "output", value_name = "OUTPUT", default_value = "text", action = clap::ArgAction::Set, value_parser = crate::output_json())]
        json: bool,
    },
    /// The health agent: the probe loop and the health+json answers.
    ///
    /// Runs the probes by cost (60 s / 5 min / 1 h), holds each check
    /// (2 runs to fail, 3 to recover), applies the allow-list, raises a
    /// change through ntfr, keeps the state in `$AO_DATA/hlth/state.json`,
    /// polls the other nodes' agents, and answers GET /health/live,
    /// /health/ready, /health, /health/merged (/healthz = live). `--once true`:
    /// every class once, the answer printed, no listener.
    #[command(after_long_help = "Examples:\n  aoex hlth serve\n  aoex hlth serve --listen 127.0.0.1:7899\n  aoex hlth serve --once true --output json")]
    Serve {
        /// The address to listen on; empty = the configuration's `listen` (default 0.0.0.0:7899).
        #[arg(long, value_name = "LISTEN", default_value = "")]
        listen: String,
        /// The estate's configuration file; empty = `$AO_HOME/config/hlth/hlth.yaml`.
        #[arg(value_hint = clap::ValueHint::AnyPath, long, value_name = "CONFIG", default_value = "")]
        config: String,
        /// true = every class once, then exit (no listener).
        #[arg(long, value_name = "ONCE", action = clap::ArgAction::Set, default_value_t = false)]
        once: bool,
        /// The form of the answer: text or json (json: with --once true: the health+json answer instead of lines).
        #[arg(long = "output", value_name = "OUTPUT", default_value = "text", action = clap::ArgAction::Set, value_parser = crate::output_json())]
        json: bool,
    },
    /// List: the services that run all the time and how their nodes belong together (service-groups), several estates in one view (estates).
    List {
        #[command(subcommand)]
        what: ListWhat,
    },
    /// Show a reading of this node, read only: `show hsm` — the PKCS#11 tokens (HSMs).
    Show {
        #[command(subcommand)]
        what: ShowWhat,
    },
    /// Start: service — a service again that was stopped by hand.
    Start {
        #[command(subcommand)]
        what: StartWhat,
    },
    /// Stop: service — a service on a node, until somebody starts it.
    Stop {
        #[command(subcommand)]
        what: StopWhat,
    },
    /// Restart: service — a service on a node, or node by node.
    Restart {
        #[command(subcommand)]
        what: RestartWhat,
    },
    /// Write the man pages (`aoex-hlth.1`, `aoex-hlth-<verb>.1`).
    #[command(hide = true)]
    GenMan {
        #[arg(long, default_value = "cli/man")]
        out: PathBuf,
    },
    /// Dump the CLI surface spec (`specs/run/cli/cli.yaml`).
    #[command(hide = true, name = "gen-specs-cli")]
    GenSpecsCli {
        #[arg(long, default_value = "specs/run/cli/cli.yaml")]
        out: PathBuf,
    },
}

/// A failure: its exit code and its catalog message.
struct Fail(u8, String);

/// The catalog's text of message `n`, `{name}` filled from `args`.
fn msg(n: u32, args: &[(&str, &str)]) -> String {
    // the catalogue's one parse and render: msgh_lib::Catalog
    match u16::try_from(n).ok().and_then(|n| msgh_lib::Catalog::from_yaml(MESSAGES).ok()?.render(n, args).ok()) {
        Some((id, text)) => format!("{id} {text}"),
        None => format!("HLTH{n:04}E (no text)"),
    }
}

/// `--output text|json` read as "json wanted" (the former `--json` is its alias, specs/run/cli/former.yaml).
pub(crate) fn output_json() -> impl clap::builder::TypedValueParser<Value = bool> {
    clap::builder::TypedValueParser::map(clap::builder::PossibleValuesParser::new(["text", "json"]), |s: String| s == "json")
}

fn release() -> String {
    std::env::var("AO_RELEASE").ok().filter(|r| !r.is_empty()).unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

fn main() -> ExitCode {
    command_spec::release_main!();
    {
        use clap::CommandFactory;
        command_spec::access::gate_shaped("hlth", &card_for, &command_spec::command_path::ClapShape(&Cli::command()));
    }
    let cli = command_spec::clap_bridge::parse_with_policy::<Cli>();
    match run(cli) {
        Ok(code) => code,
        Err(Fail(code, m)) => {
            eprintln!("{m}");
            ExitCode::from(code)
        }
    }
}

/// WHO MAY act on a service: one definition for the CLI surface spec and for the
/// access check. Every other command keeps the check's own default.
const ON_A_SERVICE: &str = "operate-services";

/// The card text of a call for the access check, in either word order.
fn card_for(verbs: &[String], _: &[String]) -> Option<String> {
    let act = |w: &str| hlth_lib::service_act::Act::ALL.iter().any(|a| a.word() == w);
    match verbs {
        [a, b, ..] if (act(a) && b == "service") || (a == "service" && act(b)) => Some(format!("permission: {ON_A_SERVICE}\n")),
        _ => None,
    }
}

fn exit_of(s: Status) -> ExitCode {
    ExitCode::from(match s {
        Status::Pass => 0,
        Status::Warn => 1,
        Status::Fail => 2,
    })
}

fn load(config: &str) -> Result<(Roots, Config, Thresholds, AllowList), Fail> {
    let roots = Roots::from_env();
    let path = if config.trim().is_empty() { roots.config_file() } else { PathBuf::from(config.trim()) };
    let cfg = Config::load(&path).map_err(|e| Fail(3, msg(1001, &[("reason", &e)])))?;
    let t = Thresholds::load(&roots.home).map_err(|e| Fail(3, msg(1002, &[("reason", &e)])))?;
    let allow = AllowList::load(&roots.allow_file()).map_err(|e| Fail(3, msg(1003, &[("reason", &e)])))?;
    Ok((roots, cfg, t, allow))
}

fn run(cli: Cli) -> Result<ExitCode, Fail> {
    match cli.command {
        Top::Status { scope, url, node, json } => {
            let scope = scope.scope();
            let a = fetch(&url, node)?;
            if node {
                let a = scoped(&a, scope);
                if json {
                    println!("{}", serde_json::to_string_pretty(&a.to_health_json(&release())).unwrap_or_default());
                } else {
                    println!("{}", tree(&a));
                }
                return Ok(exit_of(a.status));
            }
            let (m, reg) = (model_here(), registry_here());
            let (_, v) = agent::model_answer(&a, &m, &reg, scope, &release());
            let status = v["status"].as_str().and_then(Status::parse).unwrap_or(Status::Fail);
            if json {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                println!("{}", status_text(&a, &m, &reg, scope));
            }
            Ok(exit_of(status))
        }
        Top::Check { scope, class, component, config, json } => {
            let (roots, cfg, t, allow) = load(&config)?;
            let classes: Vec<Cost> = match class {
                Class::All => vec![Cost::Cheap, Cost::Request, Cost::Hourly],
                Class::Cheap => vec![Cost::Cheap],
                Class::Request => vec![Cost::Request],
                Class::Hourly => vec![Cost::Hourly],
            };
            let before = State::load(&State::path(&roots)).map(|s| s.secrets_present).unwrap_or_default();
            let node = cfg.node_name();
            let mut checks: Vec<Check> = Vec::new();
            for c in classes {
                checks.extend(agent::probe_class(c, &cfg, &t, &roots, &before));
                checks.extend(agent::remote_probes(&cfg, &t, c));
            }
            if let Some(sc) = scope.scope() {
                checks.retain(|c| Scope::of(c) == sc);
            }
            let comp = component.trim();
            if !comp.is_empty() {
                checks.retain(|c| c.component == comp);
                if checks.is_empty() {
                    return Err(Fail(3, msg(1004, &[("component", comp)])));
                }
            }
            for c in checks.iter_mut() {
                c.node = node.clone();
            }
            hlth_lib::downtime::mark(&mut checks, &hlth_lib::downtime::in_force(&cfg, &roots.home), &node, chrono::Utc::now());
            let by_hand = act::stopped_here(&roots, &cfg, &t);
            for c in checks.iter_mut().filter(|c| c.downtime.is_none()) {
                c.downtime = hlth_lib::service_act::covering(&by_hand, c, &node);
            }
            hlth_lib::deps::mark(&mut checks, &node, &cfg.dependencies);
            for c in checks.iter_mut().filter(|c| c.downtime.is_none()) {
                if let Some(p) = &c.unreachable {
                    c.output = format!("{} — {}", hlth_lib::deps::words(p), c.output);
                }
            }
            let findings = allow.apply(&mut checks, &node, chrono::Utc::now().date_naive());
            checks.extend(findings);
            let a = Answer::of(&format!("hlth@{node}"), chrono::Utc::now(), checks);
            if json {
                println!("{}", serde_json::to_string_pretty(&a.to_health_json(&release())).unwrap_or_default());
            } else {
                println!("{}", tree(&a));
            }
            Ok(exit_of(a.status))
        }
        Top::Explain { scope, check, url, json } => {
            let a = fetch(&url, false)?;
            let r = explain_scoped(&a, &model_here(), &registry_here(), scope.scope(), check.trim()).ok_or_else(|| Fail(3, msg(1005, &[("check", if check.trim().is_empty() { "(the estate's reason)" } else { check.trim() })])))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&r.0).unwrap_or_default());
            } else {
                println!("{}", r.1);
            }
            Ok(ExitCode::SUCCESS)
        }
        Top::Report { scope, period, url, json } => {
            let p = report::parse_period(&period).map_err(|e| Fail(3, msg(1010, &[("reason", &e)])))?;
            let scope = scope.scope();
            let full = format!("{}/health/report?scope={}&period={}", url.trim_end_matches('/'), scope.map(|s| s.word()).unwrap_or("all"), period.trim());
            let h = exec::get(&full, Duration::from_secs(10), None);
            let v: Value = match serde_json::from_str::<Value>(&h.body).ok().filter(|_| h.error.is_none() && h.code == Some(200)) {
                Some(v) => v,
                None => {
                    let roots = Roots::from_env();
                    let why = h.error.clone().unwrap_or_else(|| format!("HTTP {}", h.code.unwrap_or(0)));
                    eprintln!("{}", msg(1011, &[("url", &full), ("reason", &why), ("ledger", &roots.ledger_file().display().to_string())]));
                    let now = chrono::Utc::now();
                    agent::report_answer(&report::read(&roots.ledger_file()), report::watched(&roots.ledger_file()).as_deref(), scope, now - p, now)
                }
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            } else {
                let mut parts = Vec::new();
                for s in [Scope::Ao, Scope::Provider] {
                    if let Some(r) = v.get(s.word()).and_then(|x| serde_json::from_value::<report::Report>(x.clone()).ok()) {
                        parts.push(format!("{}\n{}", s.title(), report::text(&r)));
                    }
                }
                println!("{}", parts.join("\n\n"));
            }
            Ok(ExitCode::SUCCESS)
        }
        Top::Serve { listen, config, once, json } => {
            let (roots, cfg, t, allow) = load(&config)?;
            let addr = if listen.trim().is_empty() { cfg.listen_addr() } else { listen.trim().to_string() };
            let a = Agent::new(roots, cfg, t.clone(), allow, &release());
            if once {
                let ans = a.once();
                if json {
                    println!("{}", serde_json::to_string_pretty(&ans.to_health_json(&release())).unwrap_or_default());
                } else {
                    println!("{}", tree(&ans));
                }
                return Ok(exit_of(ans.status));
            }
            let l = std::net::TcpListener::bind(&addr).map_err(|e| Fail(3, msg(1006, &[("listen", &addr), ("reason", &e.to_string())])))?;
            eprintln!("{}", msg(1007, &[("listen", &addr), ("node", &a.cfg.node_name())]));
            let (st, r) = (a.state.clone(), release());
            std::thread::spawn(move || agent::serve_http(l, st, t, r));
            a.run_forever();
            Ok(ExitCode::SUCCESS)
        }
        Top::List { what: ListWhat::ServiceGroups { timeout, config, output } } => {
            let l = service_groups(&config, Duration::from_secs(timeout))?;
            match output {
                Output::Json => println!("{}", serde_json::to_string_pretty(&l).unwrap_or_default()),
                Output::Text => println!("{}", service_groups_text(&l)),
            }
            Ok(ExitCode::SUCCESS)
        }
        Top::List { what: ListWhat::Estates { timeout, config, output } } => {
            let (roots, cfg, _, _) = load(&config)?;
            if cfg.estates.is_empty() {
                return Err(Fail(3, msg(1001, &[("reason", "it names no estate (estates: [{name, url}])")])));
            }
            let rows = hlth_lib::estates::ask(&cfg.estates, &roots.home, Duration::from_secs(timeout));
            match output {
                Output::Json => println!("{}", serde_json::to_string_pretty(&json!({"kind": "estates", "status": hlth_lib::estates::worst(&rows).as_str(), "estates": rows})).unwrap_or_default()),
                Output::Text => println!("{}", hlth_lib::estates::text(&rows)),
            }
            Ok(exit_of(hlth_lib::estates::worst(&rows)))
        }
        Top::Show { what: ShowWhat::Hsm { pkcs11_module, token_label, key_label, output } } => {
            let module = fndn_pkcs11::module_for(pkcs11_module.trim());
            let facts = fndn_pkcs11::read(Path::new(&module), fndn_pkcs11::ReadOpts::default());
            let expect = fndn_pkcs11::Expect { token_label: token_label.trim().to_string(), serial: String::new(), key_labels: key_label.iter().map(|k| k.trim().to_string()).filter(|k| !k.is_empty()).collect() };
            let shown = hlth_lib::hsm::shown(facts, expect);
            match output {
                Output::Json => println!("{}", serde_json::to_string_pretty(&shown).unwrap_or_default()),
                Output::Text => print!("{}", hsm_text(&shown)),
            }
            Ok(ExitCode::from(match shown.status {
                fndn_pkcs11::Level::Ok => 0,
                fndn_pkcs11::Level::Warn => 1,
                fndn_pkcs11::Level::Fail => 2,
            }))
        }
        Top::Start { what: StartWhat::Service(a) } => act::run(hlth_lib::service_act::Act::Start, a, RunsArg::Keep),
        Top::Stop { what: StopWhat::Service(a) } => act::run(hlth_lib::service_act::Act::Stop, a.act, a.runs),
        Top::Restart { what: RestartWhat::Service(a) } => act::run(hlth_lib::service_act::Act::Restart, a.act, a.runs),
        Top::GenMan { out } => gen_man(&out).map(|_| ExitCode::SUCCESS).map_err(|e| Fail(2, e)),
        Top::GenSpecsCli { out } => gen_specs_cli(&out).map(|_| ExitCode::SUCCESS).map_err(|e| Fail(2, e)),
    }
}

/// The folder the nodes of the estate share: their list, their key.
fn plane(cfg: &Config, roots: &Roots) -> PathBuf {
    if cfg.estate.plane.trim().is_empty() { [roots.data.join("estate"), roots.data.join("cephfs/estate")].into_iter().find(|d| d.is_dir()).unwrap_or_else(|| roots.data.join("estate")) } else { PathBuf::from(cfg.estate.plane.trim()) }
}

/// Every node's health agent, this one's too.
fn agents(cfg: &Config, roots: &Roots) -> std::collections::BTreeMap<String, String> {
    let mut nodes: std::collections::BTreeMap<String, String> = hlth_lib::service_groups::estate_nodes(&plane(cfg, roots)).into_iter().map(|n| (n.clone(), format!("{n}:{DEFAULT_PORT}"))).collect();
    nodes.extend(cfg.peer_list());
    nodes.insert(cfg.node_name(), format!("127.0.0.1:{}", cfg.listen_addr().rsplit(':').next().unwrap_or("7899")));
    nodes
}

/// THE SERVICES OVER SEVERAL NODES: every node of the estate asked. This node is
/// looked at directly when its agent does not say (stopped, or of an older release).
fn service_groups(config: &str, limit: Duration) -> Result<hlth_lib::service_groups::List, Fail> {
    use hlth_lib::service_groups as sg;
    let (roots, cfg, t, _) = load(config)?;
    let cat = sg::catalogue().map_err(|e| Fail(3, msg(1012, &[("reason", &e)])))?;
    let me = cfg.node_name();
    let nodes = agents(&cfg, &roots);
    let mut asked = sg::ask(&nodes, limit);
    if asked.get(&me).is_none_or(|a| a.is_err()) {
        if let Some(a) = agent::service_groups_here(&cfg, &t, &roots, chrono::Utc::now()) {
            asked.insert(me, Ok(a));
        }
    }
    if asked.values().all(|a| a.is_err()) {
        return Err(Fail(3, msg(1012, &[("reason", "no node said what runs on it")])));
    }
    Ok(sg::merge(&cat, &asked))
}

fn service_groups_text(l: &hlth_lib::service_groups::List) -> String {
    const N: usize = 13;
    let head = ["SERVICE", "KIND", "WHAT IT IS", "STARTED BY", "MADE BY", "NODES", "STATE", "CLUSTER", "CLUSTER CANDIDATE", "TYPE", "FAULT TOLERANCE", "LEADER", "WHY NO CLUSTER"].map(String::from);
    // (how its nodes belong together is said of a service of several nodes; of one that votes, by rftm)
    let more = |n: &str| l.groups.iter().find(|g| g.cluster == n).map_or(["–", "–", "–"].map(String::from), |g| [g.summary.kind.clone(), g.summary.fault_tolerance.text.clone(), g.summary.leader.clone()]);
    let or = |t: &str, d: &str| if t.is_empty() { d.to_string() } else { t.to_string() };
    let rows: Vec<[String; N]> = std::iter::once(head)
        .chain(l.services.iter().map(|s| {
            let [t, ft, lead] = more(&s.name);
            let candidate = if s.cluster.is_empty() { s.clustering.clone() } else { "–".into() };
            [s.name.clone(), s.kind.clone(), or(&s.what_it_is, "not known"), or(&s.started_by, "not known"), if s.vendor.is_empty() { "AO".into() } else { format!("other vendor: {}", s.vendor) }, s.nodes.join(", "), s.state.clone(), or(&s.cluster, "–"), candidate, t, ft, lead, s.clustering_why.clone()]
        }))
        .collect();
    let wide: Vec<usize> = (0..N).map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0)).collect();
    let mut o: Vec<String> = rows.iter().map(|r| (0..N).map(|i| format!("{:<w$}", r[i], w = wide[i])).collect::<Vec<_>>().join("  ").trim_end().to_string()).collect();
    for v in &l.consensus {
        o.push(format!("{} votes: aoex rftm show cluster --cluster {}", v.cluster, v.cluster));
    }
    for (n, why) in &l.silent {
        o.push(format!("{n} is not known: {why}"));
    }
    o.join("\n")
}

/// `show hsm` as text: the module, each slot and token, the findings.
fn hsm_text(s: &hlth_lib::hsm::Shown) -> String {
    let f = &s.facts;
    let mut o = format!("module {}{}\n", f.module, if f.library.is_empty() { String::new() } else { format!(" ({})", f.library) });
    if let Some(e) = &f.error {
        o.push_str(&format!("  not read: {e}\n"));
    }
    if f.error.is_none() && f.slots.is_empty() {
        o.push_str("  no slot (no reader, or pcscd does not see it)\n");
    }
    for sl in &f.slots {
        o.push_str(&format!("slot {}  {}\n", sl.id, if sl.description.is_empty() { "-" } else { &sl.description }));
        let Some(t) = &sl.token else {
            o.push_str("  no token\n");
            continue;
        };
        o.push_str(&format!("  token \"{}\"  {} {}  serial {}  firmware {}{}\n", t.label, t.manufacturer, t.model, t.serial, t.firmware, if t.flags.token_initialized { "" } else { "  (not initialised)" }));
        o.push_str(&format!("  user PIN {}  SO PIN {}{}{}\n", t.user_pin, t.so_pin, if t.flags.login_required { "  login required" } else { "" }, if t.flags.protected_authentication_path { "  PIN pad" } else { "" }));
        if let Some(m) = &t.mechanisms {
            o.push_str(&format!("  mechanisms ({}): {}\n", m.len(), m.join(" ")));
        }
        if let Some(objs) = &t.objects {
            if objs.is_empty() {
                o.push_str("  public objects: none\n");
            }
            for ob in objs {
                o.push_str(&format!("  {} \"{}\"{}{}{}\n", ob.class, ob.label, if ob.key_type.is_empty() { String::new() } else { format!(" {}", ob.key_type) }, ob.bits.map(|b| format!(" {b} bits")).unwrap_or_default(), if ob.id.is_empty() { String::new() } else { format!(" id {}", ob.id) }));
            }
        }
        if let Some(p) = &t.partial {
            o.push_str(&format!("  partly read: {p}\n"));
        }
    }
    o.push_str("findings\n");
    for x in &s.findings {
        o.push_str(&format!("  {:<4} {:<10} {}\n", x.level.word(), x.check, x.text));
    }
    o.push_str(&format!("status {}\n", s.status.word()));
    o
}

/// The agent's answer, else the state it left (said on stderr).
fn fetch(url: &str, node_only: bool) -> Result<Answer, Fail> {
    let path = if node_only { "/health" } else { "/health/merged" };
    let full = format!("{}{path}", url.trim_end_matches('/'));
    let h = exec::get(&full, Duration::from_secs(10), None);
    if h.error.is_none() && matches!(h.code, Some(200) | Some(503)) {
        if let Some(a) = serde_json::from_str::<Value>(&h.body).ok().and_then(|v| Answer::from_health_json(&v)) {
            return Ok(a);
        }
    }
    let why = h.error.clone().unwrap_or_else(|| format!("HTTP {}", h.code.unwrap_or(0)));
    let roots = Roots::from_env();
    let p = State::path(&roots);
    match State::load(&p) {
        Some(st) => {
            eprintln!("{}", msg(1008, &[("url", &full), ("reason", &why), ("state", &p.display().to_string())]));
            Ok(if node_only { st.answer() } else { st.merged() })
        }
        None => Err(Fail(3, msg(1009, &[("url", &full), ("reason", &why), ("state", &p.display().to_string())]))),
    }
}

/// The roll-up model of this installation (derived from its declarations).
fn model_here() -> model::Model {
    let roots = Roots::from_env();
    let cfg = Config::load(&roots.config_file()).unwrap_or_default();
    model::derive_installed(&cfg, &roots.home)
}

/// The providers registered on this installation (prvd's connections, hlth.yaml's list).
fn registry_here() -> pv::Registry {
    let roots = Roots::from_env();
    let cfg = Config::load(&roots.config_file()).unwrap_or_default();
    pv::registry(&cfg.providers, &roots.home)
}

/// An answer narrowed to a scope (its status and reason again).
fn scoped(a: &Answer, scope: Option<Scope>) -> Answer {
    match scope {
        None => a.clone(),
        Some(s) => Answer::of(&a.service, a.time.unwrap_or_else(chrono::Utc::now), pv::of_scope(&a.checks, s)),
    }
}

/// THE STATUS per scope: the AO tree, the provider tree, or both under their titles.
fn status_text(a: &Answer, m: &model::Model, reg: &pv::Registry, scope: Option<Scope>) -> String {
    let ao = || {
        let ac = scoped(a, Some(Scope::Ao));
        model_tree(&model::rollup(m, &ac.checks), &ac)
    };
    let pr = || provider_tree(&pv::rollup(reg, &pv::of_scope(&a.checks, Scope::Provider)), a, reg);
    match scope {
        Some(Scope::Ao) => ao(),
        Some(Scope::Provider) => pr(),
        None => format!("{}\n{}\n\n{}\n{}", Scope::Ao.title(), ao(), Scope::Provider.title(), pr()),
    }
}

/// THE PROVIDER TREE: providers → class → subclass → provider → check
/// (a provider's checks shown where it is not pass).
fn provider_tree(t: &pv::Node, a: &Answer, reg: &pv::Registry) -> String {
    let line = |n: &pv::Node| match &n.reason {
        Some(k) => format!("{} — {k}: {}", n.status, n.output),
        None => n.status.as_str().to_string(),
    };
    let mut out = format!("providers {}", line(t));
    if t.children.is_empty() {
        out.push_str("\n  no provider registered (prvd connections, hlth.yaml providers.list)");
    }
    for p in &reg.problems {
        out.push_str(&format!("\n  not read: {p}"));
    }
    fn walk(n: &pv::Node, depth: usize, a: &Answer, out: &mut String) {
        let pad = "  ".repeat(depth);
        match n.level.as_str() {
            "provider" => {
                let ep = if n.endpoint.is_empty() { String::new() } else { format!(" [{}]", n.endpoint) };
                out.push_str(&format!("\n{pad}provider {} ({}){ep} {}", n.name, n.title, n.status));
                if !n.children.is_empty() {
                    // a product's parts (orcharhino: server › smart proxy), each with its checks
                    for k in &n.children {
                        walk(k, depth + 1, a, out);
                    }
                    return;
                }
                if n.status != Status::Pass || n.output == "not probed yet" {
                    for c in a.checks.iter().filter(|c| n.checks.contains(&c.key())) {
                        let mark = mark(c);
                        out.push_str(&format!("\n{pad}  {:<4} {}{mark}  {}{}", c.status.as_str(), c.check, c.output, since(c)));
                    }
                    if n.checks.is_empty() {
                        out.push_str(&format!("\n{pad}  {}", n.output));
                    }
                }
            }
            "server" | "proxy" => {
                out.push_str(&format!("\n{pad}{} {}", n.title, n.status));
                if n.status != Status::Pass {
                    for c in a.checks.iter().filter(|c| n.checks.contains(&c.key()) && c.status != Status::Pass) {
                        let mark = mark(c);
                        out.push_str(&format!("\n{pad}  {:<4} {}{mark}  {}{}", c.status.as_str(), c.check, c.output, since(c)));
                    }
                }
                for k in &n.children {
                    walk(k, depth + 1, a, out);
                }
            }
            "sources" => {
                out.push_str(&format!("\n{pad}{} {}", n.title, n.status));
                for c in a.checks.iter().filter(|c| n.checks.contains(&c.key())) {
                    out.push_str(&format!("\n{pad}  {:<4} {}  {}", c.status.as_str(), c.check, c.output));
                }
            }
            lvl => {
                out.push_str(&format!("\n{pad}{lvl} {} ({}) {}", n.name, n.title, n.status));
                for k in &n.children {
                    walk(k, depth + 1, a, out);
                }
            }
        }
    }
    for c in &t.children {
        walk(c, 1, a, &mut out);
    }
    out
}

/// THE WALK per scope: `ao` the platform's, `provider` the providers', all —
/// the AO estate's reason first when it has one, else the providers'; a
/// named target is looked up in the scopes asked.
fn explain_scoped(a: &Answer, m: &model::Model, reg: &pv::Registry, scope: Option<Scope>, target: &str) -> Option<(Value, String)> {
    let ao = scoped(a, Some(Scope::Ao));
    let pr = scoped(a, Some(Scope::Provider));
    match scope {
        Some(Scope::Ao) => explain(&ao, m, target),
        Some(Scope::Provider) => explain_provider(&pr, reg, target),
        None if target.is_empty() => {
            let r = model::rollup(m, &ao.checks);
            if r.estate.status == Status::Pass && pv::rollup(reg, &pr.checks).status != Status::Pass {
                explain_provider(&pr, reg, target)
            } else {
                explain(&ao, m, target)
            }
        }
        None => explain(&ao, m, target).or_else(|| explain_provider(&pr, reg, target)),
    }
}

/// THE PROVIDER WALK: from the provider verdict through the class, the
/// subclass and the provider to the check and its probe.
fn explain_provider(a: &Answer, reg: &pv::Registry, target: &str) -> Option<(Value, String)> {
    let t = pv::rollup(reg, &a.checks);
    let matches = |c: &Check| -> bool {
        if target.is_empty() {
            return t.reason.as_deref().is_some_and(|x| c.key() == x);
        }
        let k = c.key();
        k == target || c.about == target || format!("{}:{}", c.component, c.check) == target || reg.get(&c.about).is_some_and(|i| i.provider == target || i.class == target)
    };
    let hits: Vec<&Check> = a.checks.iter().filter(|c| matches(c)).collect();
    if hits.is_empty() {
        if target.is_empty() && t.status == Status::Pass {
            return Some((json!({"status": "pass", "scope": "provider", "explained": []}), "providers pass — nothing to explain".into()));
        }
        return None;
    }
    let bad: Vec<&Check> = hits.iter().copied().filter(|c| c.status != Status::Pass).collect();
    let chosen = if bad.is_empty() { hits } else { bad };
    let mut text = format!("providers {}{}", t.status, t.reason.as_ref().map(|x| format!(" — decided by {x}")).unwrap_or_default());
    let mut js = Vec::new();
    for c in chosen {
        let path = pv::path_of(&t, &c.key());
        for (i, n) in path.iter().enumerate().skip(1) {
            text.push_str(&format!("\n{}{} {} ({}): {}{}", "  ".repeat(i), n.level, n.name, n.title, n.status, n.reason.as_ref().map(|x| format!(" (by {x})")).unwrap_or_default()));
        }
        let pad = "  ".repeat(path.len().max(1));
        text.push_str(&format!("\n{pad}check {}: {}{}", c.check, c.status, since(c)));
        if let Some(m) = c.measured {
            text.push_str(&format!("\n{pad}  measured now: {m} (held — the status changes after it holds: 2 runs to get worse, 3 to recover)"));
        }
        text.push_str(&format!("\n{pad}  probe: {} {}", c.probe.kind, c.probe.target));
        if !c.node.is_empty() {
            text.push_str(&format!("\n{pad}  measured from: {}", c.node));
        }
        if let Some(v) = &c.value {
            text.push_str(&format!("\n{pad}  value: {v} {}", c.unit));
        }
        text.push_str(&format!("\n{pad}  output: {}", c.output));
        if let Some(i) = reg.get(&c.about) {
            text.push_str(&format!("\n{pad}  provider: {} — {}", i.provider, i.source));
        }
        text.push_str(&format!("\n{pad}  at: {}", c.time.format("%Y-%m-%d %H:%M:%S UTC")));
        if let Some(acc) = &c.accepted {
            text.push_str(&format!("\n{pad}  accepted: {} — owner {}, review {} (not counted)", acc.reason, acc.owner, acc.review));
        }
        js.push(json!({"scope": "provider", "path": path.iter().map(|n| json!({"level": n.level, "name": n.name, "status": n.status.as_str()})).collect::<Vec<_>>(), "provider": c.about, "check": c}));
    }
    Some((json!({"status": t.status.as_str(), "scope": "provider", "reason": t.reason, "explained": js}), text))
}

/// THE MODEL TREE: estate → offer → service → node → check (the checks
/// shown where a service is not pass).
fn model_tree(r: &model::Rollup, a: &Answer) -> String {
    let line = |l: &model::Level| match &l.reason {
        Some(k) => format!("{} — {k}: {}", l.status, l.output),
        None => l.status.as_str().to_string(),
    };
    let mut out = format!("estate {}", line(&r.estate));
    let by: std::collections::BTreeMap<&str, &model::Level> = r.services.iter().map(|s| (s.name.as_str(), s)).collect();
    for o in &r.offers {
        out.push_str(&format!("\n  offer {} ({}) {}", o.name, o.name.as_str().eq(&o.title).then(String::new).unwrap_or_else(|| o.title.clone()), line(o)).replace(" () ", " "));
        for (sname, _) in &o.parts {
            let Some(s) = by.get(sname.as_str()) else { continue };
            if s.checks.is_empty() {
                continue;
            }
            out.push_str(&format!("\n    service {} [{}] {}", s.name, s.rule, s.status));
            if s.status == Status::Pass {
                continue;
            }
            for (n, ns) in &s.parts {
                out.push_str(&format!("\n      node {n} {ns}"));
                for c in a.checks.iter().filter(|c| s.checks.contains(&c.key()) && &node_of(c) == n && (c.status != Status::Pass)) {
                    let mark = mark(c);
                    out.push_str(&format!("\n        {:<4} {}:{}{mark}  {}{}", c.status.as_str(), c.component, c.check, c.output, since(c)));
                }
            }
        }
    }
    let acc: Vec<&Check> = a.checks.iter().filter(|c| c.accepted.is_some()).collect();
    if !acc.is_empty() {
        out.push_str("\n  accepted (known, not counted)");
        for c in acc {
            let x = c.accepted.as_ref().unwrap();
            out.push_str(&format!("\n    {} {}  {} — owner {}, review {}", c.status.as_str(), c.key(), x.reason, x.owner, x.review));
        }
    }
    let down: Vec<&Check> = a.checks.iter().filter(|c| c.downtime.is_some() && c.status != Status::Pass).collect();
    if !down.is_empty() {
        out.push_str("\n  in downtime or stopped by hand (meant, not counted, not alerted)");
        for c in down {
            out.push_str(&format!("\n    {} {}  {}", c.status.as_str(), c.key(), hlth_lib::downtime::words(c.downtime.as_ref().unwrap())));
        }
    }
    out
}

/// A check not counted, said beside its name: accepted, in a downtime.
fn mark(c: &Check) -> &'static str {
    if c.accepted.is_some() {
        " (accepted)"
    } else if c.downtime.is_some() {
        if c.downtime.as_ref().is_some_and(|d| d.source == hlth_lib::service_act::BY_HAND) { " (stopped by hand)" } else { " (in downtime)" }
    } else if c.unreachable.is_some() {
        " (unreachable)"
    } else {
        ""
    }
}

fn node_of(c: &Check) -> String {
    if !c.about.is_empty() {
        c.about.clone()
    } else if !c.node.is_empty() {
        c.node.clone()
    } else {
        "this node".into()
    }
}

fn since(c: &Check) -> String {
    c.since.map(|s| format!("  since {}", s.format("%Y-%m-%d %H:%M"))).unwrap_or_default()
}

/// THE TREE: estate → node → component → check.
fn tree(a: &Answer) -> String {
    let mut out = format!("{} {}", a.service, a.status);
    if let Some(r) = &a.reason {
        let o = a.checks.iter().find(|c| &c.key() == r || c.key().ends_with(&format!("/{r}"))).map(|c| c.output.clone()).unwrap_or_default();
        out.push_str(&format!(" — {r}: {o}"));
    }
    let mut nodes: Vec<String> = a.checks.iter().map(node_of).collect();
    nodes.sort();
    nodes.dedup();
    for n in nodes {
        let of_node: Vec<&Check> = a.checks.iter().filter(|c| node_of(c) == n).collect();
        let (ns, _) = rollup(&of_node.iter().map(|c| (*c).clone()).collect::<Vec<_>>());
        out.push_str(&format!("\n  {n} {ns}"));
        let mut comps: Vec<&str> = of_node.iter().map(|c| c.component.as_str()).collect();
        comps.sort();
        comps.dedup();
        for comp in comps {
            let cs: Vec<Check> = of_node.iter().filter(|c| c.component == comp).map(|c| (*c).clone()).collect();
            out.push_str(&format!("\n    {comp} {}", rollup(&cs).0));
            for c in &cs {
                let mark = mark(c);
                out.push_str(&format!("\n      {:<4} {}{mark}  {}{}", c.status.as_str(), c.check, c.output, since(c)));
                if let Some(acc) = &c.accepted {
                    out.push_str(&format!("\n           accepted: {} — owner {}, review {}", acc.reason, acc.owner, acc.review));
                }
            }
        }
    }
    out
}

/// THE WALK: the checks `target` names (default the estate's reason),
/// each from the estate down to its probe.
fn explain(a: &Answer, m: &model::Model, target: &str) -> Option<(Value, String)> {
    let r = model::rollup(m, &a.checks);
    let matches = |c: &Check| -> bool {
        if target.is_empty() {
            return r.estate.reason.as_deref().or(a.reason.as_deref()).is_some_and(|x| c.key() == x);
        }
        let k = c.key();
        k == target || k.ends_with(&format!("/{target}")) || format!("{}:{}", c.component, c.check) == target || c.component == target || node_of(c) == target
    };
    let hits: Vec<&Check> = a.checks.iter().filter(|c| matches(c)).collect();
    if hits.is_empty() {
        if target.is_empty() && r.estate.status == Status::Pass {
            return Some((json!({"status": "pass", "explained": []}), format!("{} pass — nothing to explain", a.service)));
        }
        return None;
    }
    let bad: Vec<&Check> = hits.iter().copied().filter(|c| c.status != Status::Pass).collect();
    let chosen = if bad.is_empty() { hits } else { bad };
    let mut text = format!("estate {}{}", r.estate.status, r.estate.reason.as_ref().map(|x| format!(" — decided by {x}")).unwrap_or_default());
    let mut js = Vec::new();
    for c in chosen {
        let node = node_of(c);
        let node_checks: Vec<Check> = a.checks.iter().filter(|x| node_of(x) == node).cloned().collect();
        let comp_checks: Vec<Check> = node_checks.iter().filter(|x| x.component == c.component).cloned().collect();
        let (ns, nr) = rollup(&node_checks);
        let (cs, _) = rollup(&comp_checks);
        let sname = model::service_of(m, c).to_string();
        let svc = r.services.iter().find(|s| s.name == sname);
        let offers: Vec<&model::Level> = r.offers.iter().filter(|o| o.parts.iter().any(|(p, _)| p == &sname)).collect();
        for o in &offers {
            text.push_str(&format!("\n  offer {}: {}{}", o.title, o.status, o.reason.as_ref().map(|x| format!(" (by {x})")).unwrap_or_default()));
        }
        if let Some(sv) = svc {
            let members: Vec<String> = sv.parts.iter().map(|(n, s)| format!("{n} {s}")).collect();
            text.push_str(&format!("\n   service {} [rule {}]: {} — members: {}", sv.name, sv.rule, sv.status, members.join(", ")));
        }
        text.push_str(&format!("\n  node {node}: {ns}{}", nr.map(|r| format!(" (by {r})")).unwrap_or_default()));
        text.push_str(&format!("\n    component {}: {cs}", c.component));
        text.push_str(&format!("\n      check {}: {}{}", c.check, c.status, since(c)));
        if let Some(m) = c.measured {
            text.push_str(&format!("\n        measured now: {m} (held — the status changes after it holds: 2 runs to get worse, 3 to recover)"));
        }
        text.push_str(&format!("\n        probe: {} {}", c.probe.kind, c.probe.target));
        if !c.node.is_empty() && c.node != node {
            text.push_str(&format!("\n        measured from: {}", c.node));
        }
        if let Some(v) = &c.value {
            text.push_str(&format!("\n        value: {v} {}", c.unit));
        }
        text.push_str(&format!("\n        output: {}", c.output));
        if !c.detail.is_empty() {
            text.push_str("\n        the probe's answer:");
            for l in c.detail.lines() {
                text.push_str(&format!("\n          {l}"));
            }
        }
        text.push_str(&format!("\n        at: {}", c.time.format("%Y-%m-%d %H:%M:%S UTC")));
        if let Some(acc) = &c.accepted {
            text.push_str(&format!("\n        accepted: {} — owner {}, review {} (not counted)", acc.reason, acc.owner, acc.review));
        }
        js.push(json!({"estate": r.estate.status.as_str(), "offers": offers.iter().map(|o| json!({"offer": o.name, "status": o.status.as_str()})).collect::<Vec<_>>(), "service": svc.map(|s| json!({"name": s.name, "rule": s.rule, "status": s.status.as_str()})), "node": node, "node_status": ns.as_str(), "component": c.component, "component_status": cs.as_str(), "check": c}));
    }
    Some((json!({"status": r.estate.status.as_str(), "reason": r.estate.reason, "explained": js}), text))
}

fn gen_specs_cli(out: &Path) -> Result<(), String> {
    use clap::CommandFactory;
    let cmd = command_spec::clap_bridge::with_policy(Cli::command(), "hlth");
    let mut spec = command_spec::clap_bridge::dump(&cmd, "hlth", "aoex-hlth", false);
    // the right each asks, declared
    if let Some(c) = spec.commands.subcommands.get_mut("list").and_then(|n| n.subcommands.get_mut("service-groups")) {
        c.permission = Some("read".into());
    }
    // the acts on a service have a right of their own, asked before they begin
    for a in hlth_lib::service_act::Act::ALL {
        if let Some(c) = spec.commands.subcommands.get_mut(a.word()).and_then(|n| n.subcommands.get_mut("service")) {
            c.permission = Some(ON_A_SERVICE.into());
        }
    }
    let head = "\
# `hlth` — CLI surface spec: the valid commands at every level (a
# level's children live under its `commands:` wrapper) and every
# parameter (help/type/default/env/possible values).
# Generated by the binary's gen-specs-cli verb from the live clap tree —
# the Rust source stays the single definition. Regenerate after any CLI
# surface change (like gen-man).
";
    let yaml = spec.to_spec_yaml().map_err(|e| e.to_string())?;
    let yaml = command_spec::stamp_kind_markers(&yaml, &[], &[]);
    if let Some(parent) = out.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(out, format!("{head}{yaml}")).map_err(|e| e.to_string())?;
    println!("wrote {}", out.display());
    Ok(())
}

fn gen_man(out: &Path) -> Result<(), String> {
    use clap::CommandFactory;
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    fn write(cmd: &clap::Command, name: &str, out: &Path) -> Result<(), String> {
        let mut buf = Vec::new();
        clap_mangen::Man::new(cmd.clone().name(name.to_string())).render(&mut buf).map_err(|e| e.to_string())?;
        std::fs::write(out.join(format!("{name}.1")), buf).map_err(|e| e.to_string())?;
        for sub in cmd.get_subcommands().filter(|s| !s.is_hide_set()) {
            write(sub, &format!("{name}-{}", sub.get_name()), out)?;
        }
        Ok(())
    }
    write(&command_spec::clap_bridge::with_policy(Cli::command(), "hlth"), "aoex-hlth", out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer() -> Answer {
        let mut q = Check::new("ceph", "quorum", Status::Warn, "quorum", "ceph quorum_status").value(2, "monitors").output("2 of 3 monitors in quorum — out: ao02").about("ao01");
        q.node = "ao01".into();
        let d = Check::new("node", "disk:/", Status::Pass, "disk", "/").output("40 % free").about("ao01");
        let mut u = Check::new("node", "failed-unit:pmlogger_farm.service", Status::Fail, "unit", "pmlogger_farm.service").output("failed").about("ao02");
        u.accepted = Some(hlth_lib::check::Accepted { reason: "known".into(), owner: "aoops".into(), review: "2027-05-31".into() });
        Answer::of("hlth@estate", chrono::Utc::now(), vec![q, d, u])
    }

    #[test]
    fn status_tree_shows_estate_node_component_check() {
        let t = tree(&answer());
        assert!(t.starts_with("hlth@estate warn — ao01/ceph:quorum: 2 of 3"), "{t}");
        assert!(t.contains("\n  ao01 warn\n    ceph warn\n      warn quorum"), "{t}");
        assert!(t.contains("\n  ao02 pass"), "an accepted failure is not counted: {t}");
        assert!(t.contains("accepted: known — owner aoops"), "{t}");
    }

    fn m() -> model::Model {
        model::derive(&Config::parse("ceph: {}\n").unwrap(), &[], None, None, &[])
    }

    #[test]
    fn status_model_tree_walks_offer_service_node() {
        let a = answer();
        let r = model::rollup(&m(), &a.checks);
        let t = model_tree(&r, &a);
        assert!(t.starts_with("estate warn — ao01/ceph:quorum"), "{t}");
        assert!(t.contains("offer platform (AO platform) warn"), "{t}");
        assert!(t.contains("service ceph [worst] warn\n      node ao01 warn\n        warn ceph:quorum"), "{t}");
        assert!(t.contains("accepted (known, not counted)"), "{t}");
        assert!(!t.contains("in downtime or"), "no downtime, no such list: {t}");
    }

    #[test]
    fn status_model_tree_lists_what_is_in_downtime() {
        let mut c = Check::new("svc", "down", Status::Fail, "port", "127.0.0.1:9").output("refused").about("ao01");
        c.downtime = Some(serde_json::from_value(json!({"id": "patch", "source": "hlth", "comment": "kernel"})).unwrap());
        let a = Answer::of("hlth@estate", chrono::Utc::now(), vec![c]);
        let t = model_tree(&model::rollup(&m(), &a.checks), &a);
        assert!(t.contains("\n  in downtime or stopped by hand (meant, not counted, not alerted)\n    fail "), "{t}");
        assert!(t.contains("in downtime patch (hlth)"), "{t}");
    }

    #[test]
    fn explain_walks_to_the_probe() {
        let (js, text) = explain(&answer(), &m(), "").unwrap();
        assert!(text.contains("decided by ao01/ceph:quorum"), "{text}");
        assert!(text.contains("probe: quorum ceph quorum_status"), "{text}");
        assert!(text.contains("value: 2 monitors"), "{text}");
        assert_eq!(js["explained"][0]["component"], "ceph");
        assert!(text.contains("offer AO platform: warn") && text.contains("service ceph [rule worst]: warn"), "{text}");
        let (_, by_comp) = explain(&answer(), &m(), "ceph").unwrap();
        assert!(by_comp.contains("check quorum: warn"));
        let (_, by_node) = explain(&answer(), &m(), "ao02").unwrap();
        assert!(by_node.contains("accepted: known"));
        // negative: nothing of that name
        assert!(explain(&answer(), &m(), "nothing-here").is_none());
        // a passing estate explains nothing, said so
        let ok = Answer::of("hlth@estate", chrono::Utc::now(), vec![Check::new("node", "disk:/", Status::Pass, "disk", "/")]);
        assert!(explain(&ok, &m(), "").unwrap().1.contains("nothing to explain"));
    }

    #[test]
    fn serve_once_probes_every_class_and_leaves_its_state() {
        let d = tempfile::tempdir().unwrap();
        let roots = Roots { home: d.path().join("home"), data: d.path().join("data") };
        let cfg = Config::parse("node: n1\nnode_adapter: {enabled: false}\nsecrets: {enabled: false}\nprobes: [{kind: port, component: svc, target: '127.0.0.1:9', check: dead}]\n").unwrap();
        let mut a = Agent::new(roots.clone(), cfg, Thresholds::default(), AllowList::default(), "t");
        a.notify = false;
        let ans = a.once();
        assert_eq!(ans.status, Status::Fail);
        assert_eq!(ans.reason.as_deref(), Some("svc:dead"));
        let st = State::load(&State::path(&roots)).unwrap();
        assert_eq!(st.last_run.len(), 3, "every class ran once");
    }

    #[test]
    fn show_hsm_text_names_the_token_its_pin_and_the_findings() {
        use fndn_pkcs11::{ModuleFacts, ObjectFacts, SlotFacts, TokenFacts, TokenFlags};
        let fl = TokenFlags { token_initialized: true, user_pin_initialized: true, login_required: true, user_pin_count_low: true, ..Default::default() };
        let t = TokenFacts { label: "ao-unseal".into(), manufacturer: "www.CardContact.de".into(), model: "PKCS#15 emulated".into(), serial: "DENK0104251".into(), user_pin: fl.user_pin(), so_pin: fl.so_pin(), flags: fl, firmware: "3.6".into(), mechanisms: Some(vec!["CKM_ECDSA".into()]), objects: Some(vec![ObjectFacts { class: "public-key".into(), label: "ao-openbao-unseal".into(), id: "01".into(), key_type: "RSA".into(), bits: Some(3072) }]), partial: None };
        let f = ModuleFacts { module: "/usr/lib64/pkcs11/opensc-pkcs11.so".into(), library: "OpenSC 0.27".into(), slots: vec![SlotFacts { id: 0, description: "Nitrokey HSM".into(), token_present: true, token: Some(t) }], error: None };
        let s = hlth_lib::hsm::shown(f, fndn_pkcs11::Expect { token_label: "ao-unseal".into(), serial: String::new(), key_labels: vec!["ao-openbao-unseal".into()] });
        let text = hsm_text(&s);
        for want in ["module /usr/lib64/pkcs11/opensc-pkcs11.so (OpenSC 0.27)", "token \"ao-unseal\"  www.CardContact.de PKCS#15 emulated  serial DENK0104251", "user PIN count-low  SO PIN ok  login required", "public-key \"ao-openbao-unseal\" RSA 3072 bits id 01", "warn user-pin", "status warn"] {
            assert!(text.contains(want), "{want} not in:\n{text}");
        }
        // a module that is not there: said, no slot lines, fail
        let gone = hlth_lib::hsm::shown(ModuleFacts { module: "/x.so".into(), error: Some("the PKCS#11 module /x.so is not there".into()), ..Default::default() }, fndn_pkcs11::Expect::default());
        let text = hsm_text(&gone);
        assert!(text.contains("  not read: the PKCS#11 module /x.so is not there") && text.ends_with("status fail\n"), "{text}");
    }

    #[test]
    fn exit_codes_follow_the_status() {
        assert_eq!(format!("{:?}", exit_of(Status::Pass)), format!("{:?}", ExitCode::from(0)));
        assert_eq!(format!("{:?}", exit_of(Status::Warn)), format!("{:?}", ExitCode::from(1)));
        assert_eq!(format!("{:?}", exit_of(Status::Fail)), format!("{:?}", ExitCode::from(2)));
    }

    #[test]
    fn the_catalog_has_every_message_the_command_emits() {
        for n in [1001, 1002, 1003, 1004, 1005, 1006, 1007, 1008, 1009, 1010, 1011] {
            assert!(!msg(n, &[]).contains("(no text)"), "HLTH{n}");
        }
        assert!(msg(1004, &[("component", "ceph")]).starts_with("HLTH1004E "));
    }

    fn reg() -> pv::Registry {
        let i = pv::Instance { id: "servicenow/prod".into(), provider: "servicenow".into(), title: "ServiceNow prod".into(), class: "itsm".into(), url: "https://snow:443".into(), source: "connection x".into(), ..Default::default() };
        pv::Registry { instances: vec![i], ..Default::default() }
    }

    fn mixed() -> Answer {
        let mut a = answer();
        let l = Check::new("provider", "login", Status::Fail, "token", "https://snow/api").about("servicenow/prod").output("servicenow/prod: the credentials are refused (HTTP 401)");
        let r = Check::new("provider", "reach", Status::Pass, "port", "snow:443").about("servicenow/prod").output("snow:443 answers");
        a.checks.extend([l, r]);
        Answer::of("hlth@estate", chrono::Utc::now(), a.checks)
    }

    #[test]
    fn status_per_scope_shows_its_own_tree() {
        let a = mixed();
        let both = status_text(&a, &m(), &reg(), None);
        assert!(both.starts_with("AO health\nestate warn — ao01/ceph:quorum"), "{both}");
        assert!(both.contains("\n\nProvider health\nproviders fail — servicenow/prod/provider:login"), "{both}");
        assert!(both.contains("\n  class itsm (itsm) fail\n    provider servicenow/prod (ServiceNow prod) [snow:443] fail\n      fail login"), "{both}");
        let ao = status_text(&a, &m(), &reg(), Some(Scope::Ao));
        assert!(!ao.contains("provider"), "the AO tree holds no provider: {ao}");
        let pr = status_text(&a, &m(), &reg(), Some(Scope::Provider));
        assert!(pr.starts_with("providers fail") && !pr.contains("ceph"), "{pr}");
        // negative: nothing registered
        let none = status_text(&answer(), &m(), &pv::Registry::default(), Some(Scope::Provider));
        assert!(none.contains("no provider registered"), "{none}");
    }

    #[test]
    fn explain_per_scope() {
        let a = mixed();
        let (_, t) = explain_scoped(&a, &m(), &reg(), Some(Scope::Provider), "").unwrap();
        assert!(t.starts_with("providers fail — decided by servicenow/prod/provider:login"), "{t}");
        assert!(t.contains("\n  class itsm (itsm): fail") && t.contains("\n    provider servicenow/prod (ServiceNow prod): fail"), "{t}");
        assert!(t.contains("probe: token https://snow/api") && t.contains("provider: servicenow — connection x"), "{t}");
        let (js, _) = explain_scoped(&a, &m(), &reg(), None, "servicenow/prod").unwrap();
        assert_eq!(js["scope"], "provider");
        assert_eq!(js["explained"][0]["check"]["check"], "login", "a provider's id names its failing check");
        let (_, ao) = explain_scoped(&a, &m(), &reg(), None, "").unwrap();
        assert!(ao.starts_with("estate warn — decided by ao01/ceph:quorum"), "all: the AO estate's reason first: {ao}");
        // negative: an AO name in the provider scope, a provider in the AO scope
        assert!(explain_scoped(&a, &m(), &reg(), Some(Scope::Provider), "ceph").is_none());
        assert!(explain_scoped(&a, &m(), &reg(), Some(Scope::Ao), "servicenow/prod").is_none());
        assert_eq!(scoped(&a, Some(Scope::Ao)).status, Status::Warn, "the AO verdict is its own");
        assert_eq!(scoped(&a, Some(Scope::Provider)).status, Status::Fail);
    }
}

#[cfg(test)]
mod prim_msg_diff;

/// THE FORMER FORMS (specs/run/cli/former.yaml, the shared layer ao-clap
/// `command_spec::former`): each old call is rewritten to the new form the
/// parser takes, named in a warning (`--json` stays, silent); from the
/// table's release on it is refused.
#[cfg(test)]
mod former_forms {
    use clap::{CommandFactory, Parser};
    use command_spec::former::{rewrite, Table};

    fn table() -> Table {
        Table::from_yaml(include_str!("../../specs/run/cli/former.yaml")).expect("former.yaml")
    }

    fn judge(call: &[&str], release: &str) -> Result<(Vec<String>, Vec<String>), String> {
        let argv: Vec<String> = std::iter::once("aoex-hlth").chain(call.iter().copied()).map(String::from).collect();
        let cmd = crate::Cli::command();
        let r = rewrite(&argv, "hlth", Some(&table()), &command_spec::command_path::ClapShape(&cmd), Some(release))?;
        Ok((r.argv, r.warnings))
    }

    #[test]
    fn the_former_forms_run_with_a_warning_until_their_release() {
        let cases: &[(&[&str], &[&str], bool)] = &[
        (&["serve", "--once", "--json"][..], &["serve", "--once", "true", "--output", "json"][..], true),
        (&["status", "--node", "--json"][..], &["status", "--node", "true", "--output", "json"][..], true),
        (&["check", "--json"][..], &["check", "--output", "json"][..], true),
        ];
        for (old, new, warned) in cases {
            let (argv, warnings) = judge(old, "1.1.68").unwrap();
            assert_eq!(&argv[1..], *new, "{old:?}");
            assert_eq!(!warnings.is_empty(), *warned, "{old:?}: {warnings:?}");
            assert!(warnings.iter().all(|w| w.contains("is an old form")), "{warnings:?}");
            crate::Cli::try_parse_from(&argv).unwrap_or_else(|e| panic!("{old:?} -> {argv:?}: {e}"));
            if *warned {
                let refused = judge(old, "1.1.71").unwrap_err();
                assert!(refused.contains("refused since v1.1.71"), "{old:?}: {refused}");
            }
        }
    }
}
