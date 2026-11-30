//! Subscription CLI providers: FlowAI turns driven through the vendor's own
//! command line tool, signed in with the operator's subscription.
//!
//! Safety contract (see `docs/flowai.md`):
//! * one process per turn, in a fresh empty working directory, with a minimal
//!   environment that carries no API key or token;
//! * no tools: every approval, elicitation or client capability request is
//!   declined, and a turn that still reports a completed tool call fails;
//! * an OS filesystem and network sandbox around every process;
//! * bounded runtime, output size and concurrency;
//! * binaries come only from the host (environment override, `PATH` or
//!   well-known directories), never from web settings, and never from the home
//!   the CLI can write while the sandbox is on.

mod acp;
mod claude;
mod codex;
mod gemini_storage;
mod process;
mod redact;
mod sandbox;
mod seccomp;

#[cfg(test)]
mod tests;

use super::ai_providers::ChatMessage;
use crate::auth::api_error;
use af_models::ai_models::{self, PROVIDER_CLAUDE_CLI, PROVIDER_CODEX_CLI, PROVIDER_GEMINI_ACP};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use once_cell::sync::Lazy;
use std::collections::HashMap;
use std::env;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

pub(crate) use redact::sanitize_detail;
#[cfg(test)]
pub(crate) use sandbox::kernel_probed;
pub(crate) use sandbox::{SandboxConfig, SandboxState};

pub(crate) const DEFAULT_CLI_HOME: &str = "/var/lib/aetherflow/ai-cli";
const DEFAULT_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";
const DEFAULT_TIMEOUT_SECS: u64 = 180;
const MAX_TIMEOUT_SECS: u64 = 3600;
const DEFAULT_MAX_CONCURRENCY: usize = 2;
const MAX_CONCURRENCY_LIMIT: usize = 16;
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a status probe waits for a CLI slot before it is skipped.
const PROBE_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(2);
/// The `detail` of a status whose probe found every CLI slot in use.
pub(crate) const PROBE_SKIPPED_DETAIL: &str =
    "The status check was skipped because all CLI sessions are busy.";
/// Upper bound on the assistant text returned by one turn.
pub(crate) const MAX_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// A CLI-backed FlowAI provider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CliProvider {
    Claude,
    Codex,
    GeminiAcp,
}

impl CliProvider {
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        match id {
            PROVIDER_CLAUDE_CLI => Some(Self::Claude),
            PROVIDER_CODEX_CLI => Some(Self::Codex),
            PROVIDER_GEMINI_ACP => Some(Self::GeminiAcp),
            _ => None,
        }
    }

    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Claude => PROVIDER_CLAUDE_CLI,
            Self::Codex => PROVIDER_CODEX_CLI,
            Self::GeminiAcp => PROVIDER_GEMINI_ACP,
        }
    }
}

/// Which agent serves the `gemini-acp` provider.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum AcpAgent {
    #[default]
    Gemini,
    Antigravity,
}

impl AcpAgent {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "" | "gemini" => Some(Self::Gemini),
            "antigravity" => Some(Self::Antigravity),
            _ => None,
        }
    }
}

/// One executable AetherFlow knows how to drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CliTool {
    Claude,
    Codex,
    Gemini,
    Antigravity,
}

impl CliTool {
    pub(crate) fn for_provider(provider: CliProvider, agent: AcpAgent) -> Self {
        match (provider, agent) {
            (CliProvider::Claude, _) => Self::Claude,
            (CliProvider::Codex, _) => Self::Codex,
            (CliProvider::GeminiAcp, AcpAgent::Gemini) => Self::Gemini,
            (CliProvider::GeminiAcp, AcpAgent::Antigravity) => Self::Antigravity,
        }
    }

    pub(crate) const fn override_env(self) -> &'static str {
        match self {
            Self::Claude => "AF_CLAUDE_CLI",
            Self::Codex => "AF_CODEX_CLI",
            Self::Gemini => "AF_GEMINI_CLI",
            Self::Antigravity => "AF_ANTIGRAVITY_CLI",
        }
    }

    /// Executable names searched for, preferred name first.
    pub(crate) const fn binary_names(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &["claude"],
            Self::Codex => &["codex"],
            Self::Gemini => &["gemini"],
            Self::Antigravity => &["agy", "antigravity"],
        }
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code CLI",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Gemini CLI",
            Self::Antigravity => "Antigravity CLI",
        }
    }

    const fn login_args(self) -> &'static str {
        match self {
            Self::Claude => " auth login",
            Self::Codex => " login --device-auth",
            // The Gemini CLI signs in from its interactive start screen.
            Self::Gemini => "",
            Self::Antigravity => " acp --login",
        }
    }
}

/// Stable failure classes of a CLI turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CliErrorKind {
    NotInstalled,
    NotLoggedIn,
    Disabled,
    Timeout,
    Busy,
    Failed,
}

impl CliErrorKind {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::NotInstalled => "AI_CLI_NOT_INSTALLED",
            Self::NotLoggedIn => "AI_CLI_NOT_LOGGED_IN",
            Self::Disabled => "AI_PROVIDER_DISABLED",
            Self::Timeout => "AI_CLI_TIMEOUT",
            Self::Busy => "AI_CLI_BUSY",
            Self::Failed => "AI_CLI_FAILED",
        }
    }

    pub(crate) fn status(self) -> StatusCode {
        match self {
            Self::NotInstalled | Self::NotLoggedIn => StatusCode::FAILED_DEPENDENCY,
            Self::Disabled => StatusCode::CONFLICT,
            Self::Timeout => StatusCode::GATEWAY_TIMEOUT,
            Self::Busy => StatusCode::TOO_MANY_REQUESTS,
            Self::Failed => StatusCode::BAD_GATEWAY,
        }
    }

    /// Message safe for non-administrators: no paths, hosts or CLI output.
    const fn public_message(self) -> &'static str {
        match self {
            Self::NotInstalled => "This AI provider is not available on this server.",
            Self::NotLoggedIn => {
                "This AI provider is not signed in. Please contact an administrator."
            }
            Self::Disabled => "This AI provider is disabled.",
            Self::Timeout => "The AI provider took too long to answer. Please try again.",
            Self::Busy => "The AI provider is busy. Please try again shortly.",
            Self::Failed => {
                "AI generation failed due to an upstream provider error. Please try again later."
            }
        }
    }
}

/// A classified CLI failure. `message` is for administrators and is redacted.
#[derive(Debug, Clone)]
pub(crate) struct CliError {
    pub(crate) kind: CliErrorKind,
    pub(crate) message: String,
}

impl CliError {
    pub(crate) fn new(kind: CliErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: sanitize_detail(&message.into()),
        }
    }

    pub(crate) fn failed(message: impl Into<String>) -> Self {
        Self::new(CliErrorKind::Failed, message)
    }

    /// A message built only from AetherFlow's own text and host configuration,
    /// which may name long paths. Never pass CLI output here.
    pub(crate) fn trusted(kind: CliErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub(crate) fn disabled(provider: CliProvider) -> Self {
        let label = ai_models::provider_info(provider.id()).map_or(provider.id(), |p| p.label);
        Self::new(
            CliErrorKind::Disabled,
            format!("{label} is disabled. Enable it in Settings \u{2192} FlowAI."),
        )
    }

    /// The API error envelope for this failure.
    pub(crate) fn response(&self, is_admin: bool) -> Response {
        let message = if is_admin {
            self.message.clone()
        } else {
            self.kind.public_message().to_string()
        };
        api_error(self.kind.status(), self.kind.code(), message)
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind.code(), self.message)
    }
}

impl std::error::Error for CliError {}

/// Whether CLI error text says the subscription sign-in is missing or expired.
pub(crate) fn looks_unauthenticated(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "please run /login",
        "authentication required",
        "authentication_error",
        "authentication_failed",
        "invalid authentication credentials",
        "oauth token has expired",
        "401 unauthorized",
        "please log in",
        "please sign in",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Host configuration for CLI turns, normally read from the environment.
#[derive(Clone)]
pub(crate) struct CliRuntime {
    /// `HOME` of every CLI process; holds the sign-in state.
    pub(crate) home: PathBuf,
    pub(crate) timeout: Duration,
    pub(crate) probe_timeout: Duration,
    pub(crate) acquire_timeout: Duration,
    pub(crate) probe_acquire_timeout: Duration,
    pub(crate) max_output_bytes: usize,
    /// `PATH` searched for binaries and handed to the CLI.
    pub(crate) path: OsString,
    pub(crate) overrides: HashMap<CliTool, PathBuf>,
    pub(crate) well_known_dirs: Vec<PathBuf>,
    pub(crate) lang: String,
    pub(crate) semaphore: Arc<Semaphore>,
    pub(crate) sandbox: SandboxConfig,
}

static GLOBAL_SEMAPHORE: Lazy<Arc<Semaphore>> = Lazy::new(|| {
    Arc::new(Semaphore::new(parse_max_concurrency(
        env::var("AF_AI_CLI_MAX_CONCURRENCY").ok().as_deref(),
    )))
});

pub(crate) fn parse_max_concurrency(raw: Option<&str>) -> usize {
    raw.and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .map_or(DEFAULT_MAX_CONCURRENCY, |n| n.min(MAX_CONCURRENCY_LIMIT))
}

pub(crate) fn parse_timeout_secs(raw: Option<&str>) -> Duration {
    Duration::from_secs(
        raw.and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n > 0)
            .map_or(DEFAULT_TIMEOUT_SECS, |n| n.min(MAX_TIMEOUT_SECS)),
    )
}

fn non_empty_env(key: &str) -> Option<OsString> {
    env::var_os(key).filter(|v| !v.is_empty())
}

/// The CLI home from `AF_AI_CLI_HOME`, ignoring relative values.
fn configured_home() -> PathBuf {
    non_empty_env("AF_AI_CLI_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CLI_HOME))
}

/// `/usr/local/bin`, `/usr/bin`, `/opt/*/bin`, then the per-user install
/// directories of the CLI home and of the service user.
fn default_well_known_dirs(home: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![PathBuf::from("/usr/local/bin"), PathBuf::from("/usr/bin")];
    if let Ok(entries) = std::fs::read_dir("/opt") {
        let mut opt: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path().join("bin"))
            .filter(|p| p.is_dir())
            .collect();
        opt.sort();
        dirs.extend(opt);
    }
    let mut homes = vec![home.to_path_buf()];
    if let Some(user_home) = non_empty_env("HOME").map(PathBuf::from) {
        if user_home.is_absolute() && user_home != home {
            homes.push(user_home);
        }
    }
    for base in homes {
        dirs.push(base.join(".local/bin"));
        dirs.push(base.join(".npm-global/bin"));
    }
    dirs
}

fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The account the API process runs as, used in the displayed login commands.
pub(crate) fn service_user_name() -> String {
    // SAFETY: `getpwuid_r` writes only into the buffers passed here, and the
    // returned name is copied before those buffers are dropped.
    unsafe {
        let uid = libc::geteuid();
        let mut record: libc::passwd = std::mem::zeroed();
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(
            uid,
            &mut record,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut result,
        ) == 0
            && !result.is_null()
            && !record.pw_name.is_null()
        {
            return std::ffi::CStr::from_ptr(record.pw_name)
                .to_string_lossy()
                .into_owned();
        }
        format!("#{uid}")
    }
}

fn shell_quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/._-:@+=,".contains(&b))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

impl CliRuntime {
    pub(crate) fn from_env() -> Self {
        let home = configured_home();
        let overrides = [
            CliTool::Claude,
            CliTool::Codex,
            CliTool::Gemini,
            CliTool::Antigravity,
        ]
        .into_iter()
        .filter_map(|tool| non_empty_env(tool.override_env()).map(|v| (tool, PathBuf::from(v))))
        .collect();
        Self {
            well_known_dirs: default_well_known_dirs(&home),
            home,
            timeout: parse_timeout_secs(env::var("AF_AI_CLI_TIMEOUT_SECS").ok().as_deref()),
            probe_timeout: PROBE_TIMEOUT,
            acquire_timeout: ACQUIRE_TIMEOUT,
            probe_acquire_timeout: PROBE_ACQUIRE_TIMEOUT,
            max_output_bytes: MAX_OUTPUT_BYTES,
            path: non_empty_env("PATH").unwrap_or_else(|| DEFAULT_PATH.into()),
            overrides,
            lang: env::var("LANG")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "C.UTF-8".to_string()),
            semaphore: GLOBAL_SEMAPHORE.clone(),
            sandbox: SandboxConfig::from_env(),
        }
    }

    /// Resolve a binary: environment override, then `PATH`, then well-known
    /// directories. An override that cannot be run is an error rather than a
    /// reason to fall back. A program the sandbox would refuse to execute does
    /// not count as installed.
    pub(crate) fn resolve(&self, tool: CliTool) -> Result<PathBuf, CliError> {
        if let Some(path) = self.overrides.get(&tool) {
            if path.is_absolute() && is_executable_file(path) {
                if self.sandbox.blocks_program(&self.home, path) {
                    return Err(self.unrunnable(tool, path));
                }
                return Ok(path.clone());
            }
            return Err(CliError::new(
                CliErrorKind::NotInstalled,
                format!(
                    "{} is set but is not the absolute path of an executable file",
                    tool.override_env()
                ),
            ));
        }
        // Relative `PATH` entries would resolve against the working directory.
        let search = env::split_paths(&self.path)
            .filter(|dir| dir.is_absolute())
            .chain(self.well_known_dirs.iter().cloned());
        let mut unrunnable = None;
        for dir in search {
            for name in tool.binary_names() {
                let candidate = dir.join(name);
                if is_executable_file(&candidate) {
                    if !self.sandbox.blocks_program(&self.home, &candidate) {
                        return Ok(candidate);
                    }
                    unrunnable.get_or_insert(candidate);
                }
            }
        }
        if let Some(path) = unrunnable {
            return Err(self.unrunnable(tool, &path));
        }
        Err(CliError::new(
            CliErrorKind::NotInstalled,
            format!(
                "{} is not installed. Install `{}` system-wide or set {}.",
                tool.label(),
                tool.binary_names()[0],
                tool.override_env()
            ),
        ))
    }

    /// A program found where the sandbox does not let it run.
    fn unrunnable(&self, tool: CliTool, path: &Path) -> CliError {
        CliError::trusted(
            CliErrorKind::NotInstalled,
            format!(
                "{} at {} cannot run: it is inside, or leads into, the writable AI CLI home {}. Install `{}` outside that directory, or set {} to an installation elsewhere.",
                tool.label(),
                path.display(),
                self.home.display(),
                tool.binary_names()[0],
                tool.override_env()
            ),
        )
    }

    /// The command an operator runs to sign the CLI in as the service user.
    pub(crate) fn login_command(&self, tool: CliTool, binary: Option<&Path>) -> String {
        let home = shell_quote(&self.home.to_string_lossy());
        let user = shell_quote(&service_user_name());
        let (path_env, program) = match binary {
            // `sudo` replaces PATH, so spell out unusual install locations.
            Some(binary) if !is_standard_bin_dir(binary.parent()) => {
                let dir = binary
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (
                    format!(" PATH={}", shell_quote(&format!("{dir}:{DEFAULT_PATH}"))),
                    shell_quote(&binary.to_string_lossy()),
                )
            }
            Some(binary) => (
                String::new(),
                shell_quote(
                    &binary
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| tool.binary_names()[0].to_string()),
                ),
            ),
            None => (String::new(), tool.binary_names()[0].to_string()),
        };
        format!(
            "sudo -u {user} env HOME={home}{path_env} {program}{}",
            tool.login_args()
        )
    }
}

fn is_standard_bin_dir(dir: Option<&Path>) -> bool {
    dir.is_some_and(|dir| env::split_paths(DEFAULT_PATH).any(|standard| standard == dir))
}

/// One FlowAI turn for a CLI provider.
pub(crate) struct CliTurn<'a> {
    pub(crate) provider: CliProvider,
    pub(crate) agent: AcpAgent,
    /// Empty selects the CLI's own default model.
    pub(crate) model: &'a str,
    pub(crate) system_prompt: &'a str,
    pub(crate) history: &'a [ChatMessage],
    pub(crate) message: &'a str,
}

/// Fold the history and the new message into the single user turn a CLI gets.
pub(crate) fn fold_conversation(history: &[ChatMessage], message: &str) -> String {
    let turns: Vec<String> = history
        .iter()
        .filter(|m| !m.text.trim().is_empty())
        .map(|m| {
            let speaker = if matches!(
                m.role.trim().to_ascii_lowercase().as_str(),
                "assistant" | "model"
            ) {
                "Assistant"
            } else {
                "User"
            };
            format!("{speaker}: {}", m.text)
        })
        .collect();
    if turns.is_empty() {
        return message.to_string();
    }
    format!(
        "The earlier turns of this conversation follow, oldest first. Use them as context and answer only the new message.\n\n\
         <conversation_history>\n{}\n</conversation_history>\n\n\
         <new_message>\n{message}\n</new_message>",
        turns.join("\n\n")
    )
}

/// Defuse `@path` file mentions, which some CLIs expand into file contents
/// before the model sees the prompt. A zero-width space after the `@` keeps the
/// text readable. Addresses such as `user@host` are left alone.
pub(crate) fn defuse_file_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut previous: Option<char> = None;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        let starts_mention = c == '@'
            && !previous.is_some_and(|p| p.is_ascii_alphanumeric() || "._+-".contains(p))
            && chars.peek().is_some_and(|n| !n.is_whitespace());
        if starts_mention {
            out.push('\u{200b}');
        }
        previous = Some(c);
    }
    out
}

/// Run one turn and return the assistant text.
pub(crate) async fn run_turn(rt: &CliRuntime, turn: CliTurn<'_>) -> Result<String, CliError> {
    let model = turn.model.trim();
    if !model.is_empty() && (!ai_models::is_valid_model_id(model) || model.starts_with('-')) {
        return Err(CliError::failed("Invalid model identifier"));
    }
    let tool = CliTool::for_provider(turn.provider, turn.agent);
    let binary = rt.resolve(tool)?;
    let _permit = tokio::time::timeout(rt.acquire_timeout, rt.semaphore.clone().acquire_owned())
        .await
        .map_err(|_| {
            CliError::new(
                CliErrorKind::Busy,
                "All CLI sessions are in use. Try again shortly.",
            )
        })?
        .map_err(|_| CliError::failed("CLI session limiter is closed"))?;

    let prompt = fold_conversation(turn.history, turn.message);
    let model = (!model.is_empty()).then_some(model);
    let request = TurnRequest {
        model,
        system_prompt: turn.system_prompt.trim(),
        prompt: &prompt,
    };
    let deadline = tokio::time::Instant::now() + rt.timeout;
    match turn.provider {
        CliProvider::Claude => claude::run(rt, &binary, &request, deadline).await,
        CliProvider::Codex => codex::run(rt, &binary, &request, deadline).await,
        CliProvider::GeminiAcp => acp::run(rt, &binary, turn.agent, &request, deadline).await,
    }
}

/// What a protocol driver needs for one turn.
struct TurnRequest<'a> {
    model: Option<&'a str>,
    system_prompt: &'a str,
    prompt: &'a str,
}

fn timeout_error(rt: &CliRuntime) -> CliError {
    CliError::new(
        CliErrorKind::Timeout,
        format!(
            "The CLI did not finish within {} seconds",
            rt.timeout.as_secs()
        ),
    )
}

/// Sign-in state reported by a probe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AuthState {
    LoggedIn,
    LoggedOut,
    #[default]
    Unknown,
}

impl AuthState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::LoggedIn => "logged_in",
            Self::LoggedOut => "logged_out",
            Self::Unknown => "unknown",
        }
    }
}

/// How a signed-in CLI is billed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SignInMethod {
    Subscription,
    ApiKey,
}

impl SignInMethod {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Subscription => "subscription",
            Self::ApiKey => "api_key",
        }
    }
}

/// A model offered by a CLI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CliModel {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) default: bool,
}

/// What a driver learned about sign-in state and models.
#[derive(Debug, Default)]
struct DriverProbe {
    auth: AuthState,
    method: Option<SignInMethod>,
    /// Empty when the CLI could not list models.
    models: Vec<CliModel>,
}

/// Status of one CLI provider.
#[derive(Clone, Debug)]
pub(crate) struct CliStatus {
    pub(crate) provider: CliProvider,
    pub(crate) agent: AcpAgent,
    pub(crate) binary: Option<PathBuf>,
    pub(crate) version: Option<String>,
    pub(crate) auth: AuthState,
    /// `None` when signed out or when the CLI does not say.
    pub(crate) method: Option<SignInMethod>,
    /// Default model first. Falls back to the shared presets.
    pub(crate) models: Vec<CliModel>,
    /// Whether `models` came from the CLI itself.
    pub(crate) models_discovered: bool,
    pub(crate) login_command: String,
    pub(crate) error: Option<String>,
    pub(crate) sandbox: SandboxState,
    /// Set when no probe ran because every CLI slot was in use.
    pub(crate) skipped: bool,
    pub(crate) checked_at: DateTime<Utc>,
}

/// The shared presets of a CLI provider, default first.
pub(crate) fn preset_models(provider: CliProvider) -> Vec<CliModel> {
    let default = ai_models::default_model_for(provider.id());
    let mut models: Vec<CliModel> = ai_models::presets_for(provider.id())
        .map(|p| CliModel {
            id: p.id.to_string(),
            label: p.label.to_string(),
            default: Some(p.id) == default,
        })
        .collect();
    models.sort_by_key(|m| !m.default);
    models
}

/// Keep the usable, unique models and put the CLI's default first.
fn normalize_models(provider: CliProvider, models: Vec<CliModel>) -> Vec<CliModel> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<CliModel> = models
        .into_iter()
        .filter(|m| {
            ai_models::is_valid_model_id(&m.id)
                && ai_models::model_matches_provider(provider.id(), &m.id)
                && seen.insert(m.id.clone())
        })
        .take(100)
        .collect();
    out.sort_by_key(|m| !m.default);
    out
}

fn parse_version(output: &str) -> Option<String> {
    static VERSION: Lazy<regex::Regex> = Lazy::new(|| {
        regex::Regex::new(r"\d+\.\d+(\.\d+)?([-+][0-9A-Za-z.-]+)?").expect("valid version pattern")
    });
    VERSION.find(output).map(|m| m.as_str().to_string())
}

/// Inspect one CLI: installation, version, sign-in state and models.
pub(crate) async fn probe(rt: &CliRuntime, provider: CliProvider, agent: AcpAgent) -> CliStatus {
    let tool = CliTool::for_provider(provider, agent);
    let resolved = rt.resolve(tool);
    let mut status = CliStatus {
        provider,
        agent,
        binary: resolved.as_ref().ok().cloned(),
        version: None,
        auth: AuthState::Unknown,
        method: None,
        models: preset_models(provider),
        models_discovered: false,
        login_command: rt.login_command(tool, resolved.as_deref().ok()),
        error: None,
        sandbox: rt.sandbox.state(),
        skipped: false,
        checked_at: Utc::now(),
    };
    let binary = match resolved {
        Ok(binary) => binary,
        Err(error) => {
            status.error = Some(error.message);
            return status;
        }
    };
    // Probes start processes too, so they count against the session limit.
    let Ok(Ok(_permit)) = tokio::time::timeout(
        rt.probe_acquire_timeout,
        rt.semaphore.clone().acquire_owned(),
    )
    .await
    else {
        status.skipped = true;
        return status;
    };
    let probe_deadline = || tokio::time::Instant::now() + rt.probe_timeout;
    match process::run_to_end(
        rt,
        &binary,
        &["--version"],
        &process::EnvVars::new(),
        probe_deadline(),
    )
    .await
    {
        Ok(output) => status.version = parse_version(&output.stdout),
        Err(error) => status.error = Some(error.message),
    }
    let deadline = probe_deadline();
    let outcome = match provider {
        CliProvider::Claude => claude::probe(rt, &binary, deadline).await,
        CliProvider::Codex => codex::probe(rt, &binary, deadline).await,
        CliProvider::GeminiAcp => acp::probe(rt, &binary, agent, deadline).await,
    };
    match outcome {
        Ok(found) => {
            status.auth = found.auth;
            status.method = found.method;
            let models = normalize_models(provider, found.models);
            if !models.is_empty() {
                status.models = models;
                status.models_discovered = true;
            }
        }
        Err(error) => {
            if error.kind == CliErrorKind::NotLoggedIn {
                status.auth = AuthState::LoggedOut;
            }
            status.error = Some(error.message);
        }
    }
    status
}
