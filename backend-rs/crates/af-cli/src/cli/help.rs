use super::HelpTopic;
use crate::error::CliExitCode;
use serde_json::{json, Value};

/// Renders structured human help text for the requested [`HelpTopic`].
pub fn render_help_text(topic: HelpTopic) -> String {
    match topic {
        HelpTopic::General => format!(
            "\
AetherFlow Unified Rust Administrative CLI (`af` v{})
Pure bare-metal systemd + Apache2 control plane (Zero Docker).

USAGE:
  af [GLOBAL_OPTIONS] <COMMAND> [ARGS...]

GLOBAL OPTIONS:
  --json                Emit machine-readable JSON response envelope
  --socket <path>       Override runner Unix socket (default: /run/aetherflow/runner.sock)
  --root <dir>          Override filesystem root for isolated inspection/testing
  --dry-run, -n         Validate & plan without mutating live services or disk state
  -h, --help            Print help (or 'af help <topic>')
  -V, --version         Print version information

LEGACY COMPATIBILITY SHORTHANDS (`packages/system/af`):
  af install <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
  af reinstall <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
  af remove <pkg1> [pkg2...] [--purge]
  af list [--installed]
  af update [pkg] [--target-version <ver>] [--channel <stable|nightly>]
  af upgrade [--channel <stable|nightly>]

ADMINISTRATIVE DOMAINS:
  inspect     Read-only host/services/packages/cluster/actions/flowai/backups health snapshot
  package     Runner-mediated package install/reinstall/remove/update/list/info (/v1/package)
  service     Runner-mediated systemd service control (/v1/systemctl)
  quota       Runner-mediated user disk quota enforcement (/v1/quota)
  sandbox     Runner-mediated systemd unit drop-in hardening (/v1/sandbox)
  release     Atomic release status, deploy, rollback, cleanup & systemd migration (af-release)
  backup      Host backup bundle create/list/verify, restore-preflight & staged restore (af-host)
  provision   Resumable bare-metal provisioning foundation & safe config overlay (STATE_VERSION=2)
  maintenance Host maintenance utilities: tune, sentinel, clean-logs, showspace (af-host)
  hosts       Runner-mediated /etc/hosts and local DNS reconciliation (/v1/hosts)
  cluster     Read-only Peer Clustering diagnostics (link health, WG, grants, storage, transcode, audit)
  health      Verify connectivity to the privileged runner Unix socket (/v1/health)

NOTE ON UNSUPPORTED INTERACTIVE / DESTRUCTIVE FLOWS:
  - Calling 'af' with no arguments returns an explicit unsupported error (the interactive
    whiptail TUI remains in the legacy shell wrapper).
  - 'af backup restore' fails closed unless '--confirm-destructive-restore' is supplied; run
    'af backup restore-preflight' first to verify compatibility before staged restore.
",
            env!("CARGO_PKG_VERSION")
        ),
        HelpTopic::Inspect => "\
USAGE:
  af inspect [--section <s1[,s2...]>] [--db <path>] [--json] [--socket <path>] [--root <dir>] [--dry-run]

Inspect read-only AetherFlow host state across bounded, partially-degrading sections:
  host      CLI/platform version, runner health, active release channel/slot, provisioning state
  services  Core systemd units (aetherflow-api, aetherflow-runner, aetherflow-frontend, apache2)
  packages  Catalog count, installed package IDs, retained and legacy receipt counts
  cluster   Peer link summary (public/internal state, ownership, RTT, failures) & WireGuard afpeer0
  actions   Pending approval-gate summary & up to 50 items (omits untrusted reason/execution_log)
  flowai    FlowAI provider/model/CLI configuration & API key presence booleans (never decrypts keys)
  backups   Backup inventory directory, count, and latest backup artifact metadata

OPTIONS:
  --section, -s <list>  Select one or more sections (repeatable and/or comma-separated; default: all)
  --db <path>           Override SQLite database path (symlink-checked and confined under --root)

NOTES:
  - Sections degrade independently (status: ok | degraded | unavailable | skipped) without failing
    the entire command on runner socket EACCES or missing/unreadable SQLite databases.
  - Live SQLite inspection opens the database read-only (SQLITE_OPEN_READ_ONLY); on a WAL-mode
    database SQLite may create or update -shm/-wal sidecar files. Use --dry-run to validate paths
    without opening SQLite or contacting the runner socket.
  - Raw logs, journal dumps, untrusted free-text action reason/execution_log, peer last_error,
    audit detail, tokens, and decrypted secrets are intentionally omitted.
"
        .to_string(),
        HelpTopic::Package => "\
USAGE:
  af package install <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
  af package reinstall <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]
  af package remove <pkg1> [pkg2...] [--purge]
  af package update [pkg] [--target-version <ver>] [--channel <stable|nightly>]
  af package upgrade [--channel <stable|nightly>]
  af package list [--installed]
  af package info <pkg>
  af package cancel <pkg>

Mediates privileged package lifecycle operations over /run/aetherflow/runner.sock (/v1/package)
using af-runner's declarative installer primitives and script allowlist.
"
        .to_string(),
        HelpTopic::Update => "\
USAGE:
  af update <package> [--target-version <ver>] [--channel <stable|nightly>]
  af package update <package> [--target-version <ver>] [--channel <stable|nightly>]
  af update [--channel <stable|nightly>]
  af release deploy [--channel <stable|nightly>] [--local] [--offline]

Updates an installed application package over /run/aetherflow/runner.sock (/v1/package).
When --target-version is omitted, af resolves the target version from local state/DB or probes
/v1/package/probe-version before invoking CoordinatedOperation admission.
When no package argument is passed, triggers control-plane self-update (/v1/self-update);
see 'af help release' for atomic release deployment, rollback, and cleanup options.
"
        .to_string(),
        HelpTopic::Service => "\
USAGE:
  af service <start|stop|restart|reload|enable|disable|status> <service_name>

Dispatches validated SystemctlRequest payloads to /run/aetherflow/runner.sock (/v1/systemctl).
"
        .to_string(),
        HelpTopic::Quota => "\
USAGE:
  af quota set <username> <size>
  af quota check-size <size>

Dispatches validated QuotaRunnerRequest payloads to /run/aetherflow/runner.sock (/v1/quota)
and reuses af-runner's 1K block quota parser without duplicating setquota logic.
"
        .to_string(),
        HelpTopic::Sandbox => "\
USAGE:
  af sandbox apply <package>
  af sandbox render <package> [--user <username>]

Applies or previews systemd security drop-ins via af-runner (/v1/sandbox & render_systemd_sandbox_dropin).
"
        .to_string(),
        HelpTopic::Release => "\
USAGE:
  af release status [--config <path>]
  af release deploy [--channel <stable|nightly>] [--local | --via-runner] [--offline] [--from-source] [--keep-releases <n>] [--config <path>]
  af release rollback [--channel <stable|nightly>] [--local | --via-runner] [--config <path>]
  af release cleanup [--keep-releases <n>] [--config <path>]
  af release migrate-systemd [--config <path>]
  af release reconcile-transcode [--config <path>]

Deploy and rollback use the runner by default. Local execution uses the Rust release engine.
reconcile-transcode runs in-process peer-transcode unit/drop-in/tmpfiles/env reconciliation for the active release.
"
        .to_string(),
        HelpTopic::Backup => "\
USAGE:
  af backup create [--archive | --sqlite-only] [--backup-dir <dir>] [--db-path <file>] [--app-version <ver>] [--chunk-size <size>] [--operator-privileged]
  af backup list [--backup-dir <dir>]
  af backup verify <filename> [--backup-dir <dir>]
  af backup restore-preflight <filename> --target-root <staging_dir> [--backup-dir <dir>] [--host-version <ver>] [--allow-staging-overwrite]
  af backup restore <filename> --target-root <dir> --confirm-destructive-restore [--backup-dir <dir>] [--allow-overwrite] [--operator-privileged]
  af backup recover-interrupted [--target-root <dir>] [--backup-dir <dir>] [--operator-privileged]
  af backup delete <filename> [--backup-dir <dir>] [--operator-privileged]
  af backup prune [--backup-dir <dir>] [--max-retained <n>] [--retention-days <days>] [--operator-privileged]
  af backup chunk <filename> <size> [--backup-dir <dir>] [--operator-privileged]
  af backup assemble --output <filename> --sha256 <hex> <chunk1> [chunk2...] [--backup-dir <dir>] [--operator-privileged]
  af backup ownership

Run restore-preflight against the selected target before authorizing a restore.
"
        .to_string(),
        HelpTopic::Provision => "\
USAGE:
  af provision preflight [--os-release <path>] [--require-root]
  af provision status
  af provision list-steps
  af provision run [<step1> ...] [--fresh | --resume] [--no-root-check]
  af provision repair <step1> [step2...] [--no-root-check]
  af provision overlay-config <source> <target> [--force]
  af provision reset --confirm

Implements persisted resumable step state (/install/.aetherflow.state # STATE_VERSION=2),
preflight verification, explicit repair semantics, and SHA-256 sidecar config overlays.
Retains setup/AetherFlow-Setup for interactive shell bootstrap.
"
        .to_string(),
        HelpTopic::Maintenance => "\
USAGE:
  af maintenance tune [--root <path>] [--dry-run]
  af maintenance sentinel [--log-path <path>] [--threshold <n>]
  af maintenance clean-logs [--root <path>] [--max-size <bytes>] [--dry-run]
  af maintenance showspace [--root <path>] [--user <user>]
  af maintenance ownership

SHORTHANDS:
  af tune [--root <path>] [--dry-run]
  af sentinel [--log-path <path>] [--threshold <n>]
  af clean-logs [--root <path>] [--max-size <bytes>] [--dry-run]
  af showspace [--root <path>] [--user <user>]

Pure-Rust replacements for legacy packages/system/* utilities:
  tune:      writes /etc/sysctl.d/99-aetherflow-tune.conf with optimized network buffers
  sentinel:  scans /var/log/auth.log for failed login attempts and identifies offending IPs
  clean-logs: safely truncates oversized .log files under /var/log or /srv/aetherflow/lock
  showspace: calculates disk usage for /home/<user> entries with human-readable formatting
"
        .to_string(),
        HelpTopic::Hosts => "\
USAGE:
  af hosts <update|remove|reconcile> [ip] [domains...]

Manage local /etc/hosts, dnsmasq, and Pi-hole DNS mappings.
  update <ip> <domains...>      Map domains to IP in managed block
  remove <domains...>           Remove domains from hosts
  reconcile [ip] [domains...]   Reconcile /etc/hosts to authoritative domain set (defaults to 127.0.0.1)
"
        .to_string(),
        HelpTopic::Cluster => "\
USAGE:
  af cluster diagnose <link> [--db <path>] [--json] [--socket <path>] [--root <dir>] [--dry-run]

Inspect read-only Peer Clustering diagnostics for a peer link (matched by exact id, exact name,
or case-insensitive name):
  - Link health summary (canonical public state, internal ownership state, tunnel IP, endpoint,
    version, capabilities, RTT, error history)
  - Live WireGuard afpeer0 handshake and traffic counters via af-runner (/v1/peer-network)
  - Inbound (this server -> peer) and outbound (peer -> this server) grant access summaries
    (all token hashes and secrets redacted)
  - Configured NFS exports and mounts with live systemd state and sentinel probe for media mounts
    via af-runner (/v1/peer-storage); transcode/transcode_bind rows skip storage probes
  - Transcode worker capabilities, parity state, and up to 10 recent transcode jobs
  - Last 20 redacted audit trail entries related to the peer link

OPTIONS:
  --db <path>        Override SQLite database path (must stay within --root when active;
                     defaults to AF_DB_PATH, DB_PATH, AETHERFLOW_DB_PATH, DATA_DIR/STATE_DIRECTORY,
                     env files, or /var/lib/aetherflow/aetherflow.sqlite under --root)

GLOBAL OPTIONS:
  --json             Emit machine-readable JSON response envelope
  --socket <path>    Override runner Unix socket (default: /run/aetherflow/runner.sock)
  --root <dir>       Override filesystem root for isolated inspection (confines DB paths)
  --dry-run, -n      Print resolved database and socket paths without opening SQLite or runner IPC
"
        .to_string(),
    }
}

fn subcmd(
    name: &str,
    aliases: &[&str],
    usage: &str,
    summary: &str,
    read_only: bool,
    mutates_host: bool,
) -> Value {
    json!({
        "name": name,
        "aliases": aliases,
        "usage": usage,
        "summary": summary,
        "read_only": read_only,
        "mutates_host": mutates_host,
    })
}

fn domain_catalog_entries() -> Vec<Value> {
    vec![
        json!({
            "domain": "inspect",
            "aliases": [],
            "summary": "Read-only host/services/packages/cluster/actions/flowai/backups health snapshot with partial degradation",
            "read_only": true,
            "mutates_host": false,
            "subcommands": [
                subcmd(
                    "inspect",
                    &[],
                    "af inspect [--section <s1[,s2...]>] [--db <path>]",
                    "Inspect selected or all 7 host sections without failing closed on runner EACCES or missing DB",
                    true,
                    false
                )
            ]
        }),
        json!({
            "domain": "package",
            "aliases": ["pkg", "install", "reinstall", "remove", "uninstall", "list", "update", "upgrade"],
            "summary": "Runner-mediated package install, reinstall, remove, update, list, info, and cancel (/v1/package)",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("install", &[], "af package install <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]", "Install one or more allowlisted packages via runner", false, true),
                subcmd("reinstall", &[], "af package reinstall <pkg1> [pkg2...] [--port <port>] [--channel <stable|nightly>]", "Reinstall one or more allowlisted packages in-place", false, true),
                subcmd("remove", &["uninstall"], "af package remove <pkg1> [pkg2...] [--purge]", "Remove (and optionally purge) allowlisted packages", false, true),
                subcmd("update", &[], "af package update [pkg] [--target-version <ver>] [--channel <stable|nightly>]", "Update a specific package or trigger control-plane self-update", false, true),
                subcmd("upgrade", &[], "af package upgrade [--channel <stable|nightly>]", "Trigger control-plane self-update on the requested channel", false, true),
                subcmd("list", &[], "af package list [--installed]", "List catalog packages and canonical/retained/legacy lockfile status", true, false),
                subcmd("info", &["inspect"], "af package info <pkg>", "Inspect package lockfile, service, and sandbox metadata", true, false),
                subcmd("cancel", &[], "af package cancel <pkg>", "Request cooperative cancellation of an active package operation", false, true),
            ]
        }),
        json!({
            "domain": "service",
            "aliases": ["svc", "systemctl"],
            "summary": "Runner-mediated systemd service control (/v1/systemctl)",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("start", &[], "af service start <unit>", "Start a managed systemd unit", false, true),
                subcmd("stop", &[], "af service stop <unit>", "Stop a managed systemd unit", false, true),
                subcmd("restart", &[], "af service restart <unit>", "Restart a managed systemd unit", false, true),
                subcmd("reload", &[], "af service reload <unit>", "Reload a managed systemd unit", false, true),
                subcmd("enable", &[], "af service enable <unit>", "Enable a managed systemd unit at boot", false, true),
                subcmd("disable", &[], "af service disable <unit>", "Disable a managed systemd unit at boot", false, true),
                subcmd("status", &[], "af service status <unit>", "Query status of a managed systemd unit", true, false),
            ]
        }),
        json!({
            "domain": "quota",
            "aliases": ["setdisk"],
            "summary": "Runner-mediated user disk quota enforcement (/v1/quota)",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("set", &[], "af quota set <username> <size>", "Apply user filesystem disk quota via runner", false, true),
                subcmd("check-size", &["parse"], "af quota check-size <size>", "Validate and convert a quota size string into 1K blocks", true, false),
            ]
        }),
        json!({
            "domain": "sandbox",
            "aliases": [],
            "summary": "Runner-mediated systemd unit drop-in hardening (/v1/sandbox)",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("apply", &[], "af sandbox apply <package>", "Apply systemd sandbox drop-in for a package via runner", false, true),
                subcmd("render", &["preview"], "af sandbox render <package> [--user <username>]", "Preview rendered systemd sandbox drop-in without writing to disk", true, false),
            ]
        }),
        json!({
            "domain": "release",
            "aliases": ["self-update"],
            "summary": "Atomic release status, deploy, rollback, cleanup, systemd migration, and transcode reconciliation",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("status", &[], "af release status [--config <path>]", "Inspect active release slot, channel, previous slot, and recovery state", true, false),
                subcmd("deploy", &[], "af release deploy [--channel <stable|nightly>] [--local | --via-runner]", "Deploy an AetherFlow release via runner or local engine", false, true),
                subcmd("rollback", &[], "af release rollback [--channel <stable|nightly>] [--local | --via-runner]", "Roll back to the previous verified release slot", false, true),
                subcmd("cleanup", &[], "af release cleanup [--keep-releases <n>] [--config <path>]", "Prune older release slots beyond retention count", false, true),
                subcmd("migrate-systemd", &[], "af release migrate-systemd [--config <path>]", "Migrate legacy PM2/Apache configs to bare-metal systemd", false, true),
                subcmd("reconcile-transcode", &[], "af release reconcile-transcode [--config <path>]", "Reconcile peer-transcode shim, env, tmpfiles, and systemd drop-ins", false, true),
            ]
        }),
        json!({
            "domain": "backup",
            "aliases": [],
            "summary": "Host backup creation, SHA-256 verification, non-destructive restore-preflight, and confirmed staged restore",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("create", &[], "af backup create [--archive | --sqlite-only] [--backup-dir <dir>]", "Create a verified SQLite snapshot or host archive backup", false, true),
                subcmd("list", &["ls"], "af backup list [--backup-dir <dir>]", "List inventoried backup artifacts and sidecar status", true, false),
                subcmd("verify", &[], "af backup verify <filename> [--backup-dir <dir>]", "Verify SHA-256 sidecar and manifest integrity", true, false),
                subcmd("restore-preflight", &["plan-restore", "preflight"], "af backup restore-preflight <filename> --target-root <dir>", "Run non-destructive restore compatibility and collision preflight", true, false),
                subcmd("restore", &[], "af backup restore <filename> --target-root <dir> --confirm-destructive-restore", "Execute confirmed staged restore with pre-restore backup and rollback", false, true),
                subcmd("recover-interrupted", &["recover"], "af backup recover-interrupted [--target-root <dir>]", "Recover an interrupted staged restore from provenance journal", false, true),
                subcmd("delete", &["rm"], "af backup delete <filename> [--backup-dir <dir>]", "Delete a backup artifact and its companion sidecars/chunks", false, true),
                subcmd("prune", &[], "af backup prune [--max-retained <n>] [--retention-days <days>]", "Prune expired backup artifacts by count and age", false, true),
                subcmd("chunk", &[], "af backup chunk <filename> [--size <size>]", "Split an existing backup into fixed-size chunks", false, true),
                subcmd("assemble", &[], "af backup assemble --output <filename> --sha256 <hex> <chunks...>", "Reassemble verified backup chunks and verify SHA-256", false, true),
                subcmd("ownership", &["registry"], "af backup ownership", "Display canonical legacy maintenance helper ownership registry", true, false),
            ]
        }),
        json!({
            "domain": "provision",
            "aliases": ["setup"],
            "summary": "Resumable bare-metal provisioning foundation (STATE_VERSION=2) and safe config overlay",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("preflight", &[], "af provision preflight [--os-release <path>] [--require-root]", "Run non-destructive OS/FHS/lockfile preflight checks", true, false),
                subcmd("status", &[], "af provision status", "Inspect persisted STATE_VERSION=2 completion and configuration state", true, false),
                subcmd("list-steps", &["steps"], "af provision list-steps", "List canonical provisioning steps and Rust foundation status", true, false),
                subcmd("run", &["resume"], "af provision run [<steps...>] [--fresh | --resume]", "Execute or resume bounded Rust-native provisioning steps", false, true),
                subcmd("repair", &[], "af provision repair <steps...>", "Clear completion markers for named steps and re-execute them", false, true),
                subcmd("overlay-config", &[], "af provision overlay-config <source> <target> [--force]", "Apply SHA-256 sidecar config overlay preserving operator backups", false, true),
                subcmd("reset", &[], "af provision reset --confirm", "Clear persisted /install/.aetherflow.state and .aetherflow.conf", false, true),
            ]
        }),
        json!({
            "domain": "maintenance",
            "aliases": ["tune", "af-tune", "sentinel", "af-sentinel", "clean-log", "clean-logs", "showspace"],
            "summary": "Host maintenance utilities (network sysctl tuning, auth log sentinel, log cleanup, home space)",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("tune", &[], "af maintenance tune [--root <path>]", "Apply BBR/high-BDP sysctl network tuning configuration", false, true),
                subcmd("sentinel", &[], "af maintenance sentinel [--log-path <path>] [--threshold <n>]", "Scan auth log for repeated failed SSH login attempts", true, false),
                subcmd("clean-logs", &["clean-log"], "af maintenance clean-logs [--root <path>] [--max-size <bytes>]", "Safely truncate oversized log files under /var/log and legacy lock dirs", false, true),
                subcmd("showspace", &[], "af maintenance showspace [--root <path>] [--user <user>]", "Inspect /home/<user> disk usage", true, false),
                subcmd("ownership", &["registry"], "af maintenance ownership", "Display canonical maintenance helper ownership registry", true, false),
            ]
        }),
        json!({
            "domain": "hosts",
            "aliases": ["dns"],
            "summary": "Runner-mediated /etc/hosts and local DNS reconciliation (/v1/hosts)",
            "read_only": false,
            "mutates_host": true,
            "subcommands": [
                subcmd("update", &[], "af hosts update <ip> <domain...>", "Add or refresh domain mappings in managed host block", false, true),
                subcmd("remove", &[], "af hosts remove <domain...>", "Remove domain mappings from managed host block", false, true),
                subcmd("reconcile", &[], "af hosts reconcile [ip] [domains...]", "Reconcile managed host mappings to an authoritative domain set", false, true),
            ]
        }),
        json!({
            "domain": "cluster",
            "aliases": [],
            "summary": "Read-only Peer Clustering diagnostics (link health, WireGuard, grants, storage, transcode, audit)",
            "read_only": true,
            "mutates_host": false,
            "subcommands": [
                subcmd("diagnose", &[], "af cluster diagnose <link> [--db <path>]", "Inspect read-only peer link diagnostics and redacted audit trail", true, false),
            ]
        }),
        json!({
            "domain": "health",
            "aliases": ["ping", "status"],
            "summary": "Verify connectivity to the privileged runner Unix socket (/v1/health)",
            "read_only": true,
            "mutates_host": false,
            "subcommands": []
        }),
        json!({
            "domain": "version",
            "aliases": ["-V", "--version"],
            "summary": "Print af CLI binary version and target OS/architecture metadata",
            "read_only": true,
            "mutates_host": false,
            "subcommands": []
        }),
        json!({
            "domain": "help",
            "aliases": ["-h", "--help"],
            "summary": "Print human usage text or machine-readable capability catalog (--json)",
            "read_only": true,
            "mutates_host": false,
            "subcommands": []
        }),
    ]
}

fn topic_matches_domain(topic: HelpTopic, domain: &str) -> bool {
    match topic {
        HelpTopic::General => true,
        HelpTopic::Inspect => domain == "inspect",
        HelpTopic::Package => domain == "package",
        HelpTopic::Update => matches!(domain, "package" | "release"),
        HelpTopic::Service => domain == "service",
        HelpTopic::Quota => domain == "quota",
        HelpTopic::Sandbox => domain == "sandbox",
        HelpTopic::Release => domain == "release",
        HelpTopic::Backup => domain == "backup",
        HelpTopic::Provision => domain == "provision",
        HelpTopic::Maintenance => domain == "maintenance",
        HelpTopic::Hosts => domain == "hosts",
        HelpTopic::Cluster => domain == "cluster",
    }
}

/// Builds the machine-readable capability catalog attached to `CliResponseEnvelope.data`
/// for `af help [topic] --json`.
pub fn build_help_catalog_data(topic: HelpTopic) -> Value {
    let global_flags = json!([
        {
            "flag": "--json",
            "short": null,
            "takes_value": false,
            "value_hint": null,
            "description": "Emit machine-readable JSON CliResponseEnvelope"
        },
        {
            "flag": "--socket",
            "short": null,
            "takes_value": true,
            "value_hint": "<path>",
            "description": "Override privileged runner Unix socket path (default: /run/aetherflow/runner.sock)"
        },
        {
            "flag": "--root",
            "short": null,
            "takes_value": true,
            "value_hint": "<dir>",
            "description": "Override filesystem root for isolated inspection, testing, backup preflight, or staging"
        },
        {
            "flag": "--dry-run",
            "short": "-n",
            "takes_value": false,
            "value_hint": null,
            "description": "Validate arguments and plan actions without mutating live services, SQLite, or disk state"
        },
        {
            "flag": "--help",
            "short": "-h",
            "takes_value": false,
            "value_hint": null,
            "description": "Print general or topic-specific help (or JSON capability catalog with --json)"
        },
        {
            "flag": "--version",
            "short": "-V",
            "takes_value": false,
            "value_hint": null,
            "description": "Print af CLI binary version and platform metadata"
        }
    ]);

    let commands: Vec<Value> = domain_catalog_entries()
        .into_iter()
        .filter(|entry| {
            entry
                .get("domain")
                .and_then(Value::as_str)
                .is_some_and(|domain| topic_matches_domain(topic, domain))
        })
        .collect();

    let exit_codes: Vec<Value> = CliExitCode::ALL
        .into_iter()
        .map(|code| {
            json!({
                "code": code.as_i32(),
                "slug": code.code_slug(),
                "meaning": code.meaning(),
            })
        })
        .collect();

    json!({
        "topic": topic.as_str(),
        "binary": "af",
        "version": env!("CARGO_PKG_VERSION"),
        "global_flags": global_flags,
        "commands": commands,
        "exit_codes": exit_codes,
    })
}
