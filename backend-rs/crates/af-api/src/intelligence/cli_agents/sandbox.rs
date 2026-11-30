//! The OS-level boundary around every CLI process: a Landlock ruleset and a
//! seccomp filter applied in the child between `fork` and `exec`.
//!
//! The vendor flags that disable tools are the first barrier. This one holds
//! when a CLI runs a local operation anyway: it can read system files and its
//! own installation, write only the CLI home and a few character devices, and
//! cannot reach the API's database, secrets or backups. Where the kernel
//! supports it, TCP is limited to the allowed ports and signals and abstract
//! unix sockets stay inside the sandbox. Landlock does not cover unix sockets
//! that have a path, so [`super::seccomp`] denies creating unix sockets. See
//! `docs/flowai.md`.

use super::seccomp::{kernel_supports_filter, SocketFilter};
use super::{CliError, CliErrorKind};
use landlock::{
    Access as _, AccessFs, AccessNet, BitFlags, NetPort, PathBeneath, PathFd, Ruleset,
    RulesetAttr as _, RulesetCreated, RulesetCreatedAttr as _, RulesetError, RulesetStatus, Scope,
    ABI,
};
use once_cell::sync::Lazy;
use std::env;
use std::ffi::OsStr;
use std::io::Read as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::sync::Once;

/// Kernel ABI that provides every restriction used here (signal and abstract
/// unix socket scoping).
const FULL_ABI: i32 = 6;
const DEFAULT_PORT: u16 = 443;

/// Readable and executable: programs, libraries and system configuration.
const SYSTEM_ROOTS: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/etc",
    "/opt",
    "/nix/store",
    "/snap",
];
/// Readable only. Other processes' memory, environment and file descriptors
/// stay closed because Landlock also restricts `ptrace`-style access.
const KERNEL_ROOTS: &[&str] = &["/proc", "/sys"];
/// Readable and writable character devices.
const DEVICES: &[&str] = &["/dev/null", "/dev/zero", "/dev/random", "/dev/urandom"];
/// Files below otherwise denied directories that CLIs need. `/etc/resolv.conf`
/// is a link into `/run` with systemd-resolved, and DNS fails without it.
const LINKED_SYSTEM_FILES: &[&str] = &["/etc/resolv.conf"];
/// API configuration and releases below the readable system roots.
const API_SECRET_PATHS: &[&str] = &["/etc/aetherflow", "/opt/AetherFlow"];
const DEFAULT_DATA_DIR: &str = "/var/lib/aetherflow";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SandboxMode {
    /// Enforce what the kernel supports.
    #[default]
    Auto,
    /// Refuse to run without full enforcement.
    Required,
    Off,
}

impl SandboxMode {
    /// Parse `AF_AI_CLI_SANDBOX`. An unknown value is treated as `required`, so
    /// a typo never weakens the sandbox.
    pub(crate) fn parse(raw: Option<&str>) -> Self {
        match raw.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("" | "auto") => Self::Auto,
            Some("off") => Self::Off,
            Some("required") => Self::Required,
            Some(_) => {
                tracing::warn!(
                    "AF_AI_CLI_SANDBOX must be auto, required or off; treating it as required"
                );
                Self::Required
            }
        }
    }
}

/// How much of the sandbox applies to CLI processes on this host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SandboxState {
    Enforced,
    Partial,
    Unavailable,
    Off,
}

impl SandboxState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Enforced => "enforced",
            Self::Partial => "partial",
            Self::Unavailable => "unavailable",
            Self::Off => "off",
        }
    }
}

/// The Landlock ABI of the running kernel; 0 when Landlock is not usable.
fn detect_kernel_abi() -> i32 {
    const LANDLOCK_CREATE_RULESET_VERSION: libc::c_uint = 1;
    // SAFETY: the version query takes a null attribute pointer and size 0, and
    // writes no memory.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    i32::try_from(version).map_or(0, |v| v.max(0))
}

static KERNEL_ABI: Lazy<i32> = Lazy::new(detect_kernel_abi);
static KERNEL_SECCOMP: Lazy<bool> = Lazy::new(kernel_supports_filter);

/// Parse `AF_AI_CLI_ALLOWED_PORTS`: extra TCP ports besides 443.
pub(crate) fn parse_ports(raw: Option<&str>) -> Vec<u16> {
    let mut ports = vec![DEFAULT_PORT];
    for entry in raw.unwrap_or_default().split(',').map(str::trim) {
        if entry.is_empty() {
            continue;
        }
        match entry.parse::<u16>() {
            Ok(port) if port > 0 => {
                if !ports.contains(&port) {
                    ports.push(port);
                }
            }
            _ => tracing::warn!("Ignoring an invalid port in AF_AI_CLI_ALLOWED_PORTS"),
        }
    }
    ports
}

/// The paths that hold the API's own state.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProtectedPaths {
    /// Data directories, the database and backups. The CLI home may live
    /// inside a data directory but must never equal or contain any of these.
    pub(crate) state: Vec<PathBuf>,
    /// Secrets and releases that the readable system roots would otherwise
    /// expose. The CLI home must not overlap them at all.
    pub(crate) secrets: Vec<PathBuf>,
}

impl ProtectedPaths {
    /// Locate the API's state the same way `af-db` and the backup code do.
    fn from_env() -> Self {
        let mut state = vec![PathBuf::from(DEFAULT_DATA_DIR)];
        for key in ["DATA_DIR", "AETHERFLOW_DATA_DIR", "STATE_DIRECTORY"] {
            // systemd separates several state directories with colons.
            if let Some(value) = env::var_os(key) {
                state.extend(env::split_paths(&value).filter(|p| !p.as_os_str().is_empty()));
            }
        }
        let database = af_db::get_db_path();
        if database != ":memory:" && !database.starts_with("file:") {
            let database = PathBuf::from(database);
            if let Some(parent) = database.parent().filter(|p| !p.as_os_str().is_empty()) {
                state.push(parent.to_path_buf());
            }
            state.push(database);
        }
        state.push(crate::storage::get_backup_dir());

        let mut secrets: Vec<PathBuf> = API_SECRET_PATHS.iter().map(PathBuf::from).collect();
        if let Some(file) = env::var_os("AETHERFLOW_ENV_FILE").filter(|v| !v.is_empty()) {
            secrets.push(PathBuf::from(file));
        }
        // `dotenvy` reads the working directory's `.env`.
        if let Ok(cwd) = env::current_dir() {
            secrets.push(cwd.join(".env"));
        }
        Self { state, secrets }
    }
}

/// Resolve links as far as the path exists, so comparisons see real locations.
fn resolve_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
    };
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        if let Ok(mut resolved) = existing.canonicalize() {
            resolved.extend(missing.iter().rev());
            return resolved;
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name.to_os_string());
                existing = parent;
            }
            _ => return absolute,
        }
    }
}

/// The sandbox settings of one [`super::CliRuntime`].
#[derive(Clone, Debug)]
pub(crate) struct SandboxConfig {
    pub(crate) mode: SandboxMode,
    pub(crate) ports: Vec<u16>,
    pub(crate) protected: ProtectedPaths,
    /// Landlock ABI of the kernel; tests lower it to exercise older hosts.
    pub(crate) kernel_abi: i32,
    /// Whether the seccomp filter works on this kernel and architecture.
    pub(crate) seccomp: bool,
}

impl SandboxConfig {
    pub(crate) fn new(mode: SandboxMode) -> Self {
        Self {
            mode,
            ports: vec![DEFAULT_PORT],
            protected: ProtectedPaths::default(),
            kernel_abi: *KERNEL_ABI,
            seccomp: *KERNEL_SECCOMP,
        }
    }

    pub(crate) fn from_env() -> Self {
        Self {
            ports: parse_ports(env::var("AF_AI_CLI_ALLOWED_PORTS").ok().as_deref()),
            protected: ProtectedPaths::from_env(),
            ..Self::new(SandboxMode::parse(
                env::var("AF_AI_CLI_SANDBOX").ok().as_deref(),
            ))
        }
    }

    pub(crate) fn state(&self) -> SandboxState {
        match self.mode {
            SandboxMode::Off => SandboxState::Off,
            _ if self.kernel_abi >= FULL_ABI && self.seccomp => SandboxState::Enforced,
            _ if self.kernel_abi >= 1 || self.seccomp => SandboxState::Partial,
            _ => SandboxState::Unavailable,
        }
    }

    /// Refuse a CLI home that would hand the API's own state to the CLI.
    fn check_home(&self, home: &Path) -> Result<(), CliError> {
        let home = resolve_path(home);
        let refuse = |path: &Path| {
            Err(CliError::trusted(
                CliErrorKind::Failed,
                format!(
                    "Refusing to start: the AI CLI home {} overlaps AetherFlow's own data at {}. Set AF_AI_CLI_HOME to a dedicated directory.",
                    home.display(),
                    path.display()
                ),
            ))
        };
        for path in self.protected.state.iter().map(|p| resolve_path(p)) {
            if path.starts_with(&home) {
                return refuse(&path);
            }
        }
        for path in self.protected.secrets.iter().map(|p| resolve_path(p)) {
            if path.starts_with(&home) || home.starts_with(&path) {
                return refuse(&path);
            }
        }
        Ok(())
    }

    /// Restrict `command` before it is spawned. `search_path` is the `PATH` the
    /// child receives, used to locate a script's interpreter.
    pub(super) fn apply(
        &self,
        command: &mut std::process::Command,
        home: &Path,
        binary: &Path,
        search_path: &OsStr,
    ) -> Result<(), CliError> {
        self.check_home(home)?;
        let state = self.state();
        if state != SandboxState::Enforced {
            static WARNED: Once = Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    sandbox = state.as_str(),
                    landlock_abi = self.kernel_abi,
                    seccomp = self.seccomp,
                    "The AI CLI sandbox is not fully enforced on this host"
                );
            });
        }
        if self.mode == SandboxMode::Required && state != SandboxState::Enforced {
            return Err(CliError::trusted(
                CliErrorKind::Failed,
                format!(
                    "AF_AI_CLI_SANDBOX requires full enforcement (Landlock ABI {FULL_ABI} or newer and a seccomp filter on x86_64 or aarch64), but this host provides Landlock ABI {} and {} seccomp filter",
                    self.kernel_abi,
                    if self.seccomp { "a" } else { "no" }
                ),
            ));
        }
        if matches!(state, SandboxState::Off | SandboxState::Unavailable) {
            return Ok(());
        }
        let build_failed = |error: &dyn std::fmt::Display| {
            CliError::failed(format!("Cannot build the AI CLI sandbox: {error}"))
        };
        let ruleset = (self.kernel_abi >= 1)
            .then(|| self.ruleset(home, binary, search_path))
            .transpose()
            .map_err(|error| build_failed(&error))?;
        let filter = self
            .seccomp
            .then(SocketFilter::build)
            .transpose()
            .map_err(|error| build_failed(&error))?;
        // SAFETY: the closure runs in the forked child. It only duplicates a
        // descriptor and makes the `prctl`, `landlock_restrict_self` and
        // `seccomp` system calls on a ruleset and programs built beforehand,
        // and builds its errors from raw OS codes, so it neither allocates nor
        // takes locks.
        unsafe {
            command.pre_exec(move || {
                if let Some(ruleset) = &ruleset {
                    let denied = || std::io::Error::from_raw_os_error(libc::EPERM);
                    // Also sets `PR_SET_NO_NEW_PRIVS`.
                    let status = ruleset.try_clone()?.restrict_self().map_err(|_| denied())?;
                    if status.ruleset == RulesetStatus::NotEnforced {
                        return Err(denied());
                    }
                }
                // Last, so the filter cannot interfere with the setup above.
                if let Some(filter) = &filter {
                    filter.install()?;
                }
                Ok(())
            });
        }
        Ok(())
    }

    fn ruleset(
        &self,
        home: &Path,
        binary: &Path,
        search_path: &OsStr,
    ) -> Result<RulesetCreated, RulesetError> {
        let abi = match self.kernel_abi {
            ..=0 => ABI::Unsupported,
            1 => ABI::V1,
            2 => ABI::V2,
            3 => ABI::V3,
            4 => ABI::V4,
            5 => ABI::V5,
            _ => ABI::V6,
        };
        let mut ruleset = Ruleset::default().handle_access(AccessFs::from_all(abi))?;
        if self.kernel_abi >= 4 {
            // Only the listed ports are connectable; binding is always denied.
            ruleset = ruleset.handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)?;
        }
        if self.kernel_abi >= 6 {
            ruleset = ruleset.scope(Scope::AbstractUnixSocket | Scope::Signal)?;
        }
        let mut rules = Rules {
            ruleset: ruleset.create()?,
            protected: self
                .protected
                .state
                .iter()
                .chain(&self.protected.secrets)
                .map(|p| resolve_path(p))
                .collect(),
        };
        let supported = AccessFs::from_all(abi);
        let read_execute = AccessFs::from_read(abi);
        let read = (AccessFs::ReadFile | AccessFs::ReadDir) & supported;
        let device = (AccessFs::ReadFile | AccessFs::WriteFile | AccessFs::Truncate) & supported;
        // No execution and no device nodes in the writable home.
        let read_write = supported
            & !(AccessFs::Execute | AccessFs::MakeChar | AccessFs::MakeBlock | AccessFs::IoctlDev);

        for root in SYSTEM_ROOTS {
            rules.grant(Path::new(root), read_execute)?;
        }
        for root in KERNEL_ROOTS {
            rules.add(Path::new(root), read)?;
        }
        for path in DEVICES {
            rules.add(Path::new(path), device)?;
        }
        for link in LINKED_SYSTEM_FILES {
            if let Ok(target) = Path::new(link).canonicalize() {
                rules.grant(&target, AccessFs::ReadFile.into())?;
            }
        }
        for (path, whole_directory) in granted_program_paths(home, binary, search_path) {
            let target = if whole_directory {
                path.parent().filter(|dir| !is_broad_directory(dir))
            } else {
                None
            };
            rules.grant(target.unwrap_or(&path), read_execute)?;
        }
        // The home was checked above: it contains none of the API's state.
        rules.add(home, read_write)?;

        if self.kernel_abi >= 4 {
            for &port in &self.ports {
                rules.ruleset = rules
                    .ruleset
                    .add_rule(NetPort::new(port, AccessNet::ConnectTcp))?;
            }
        }
        Ok(rules.ruleset)
    }
}

struct Rules {
    ruleset: RulesetCreated,
    protected: Vec<PathBuf>,
}

impl Rules {
    /// Allow `access` beneath `path`. Paths that do not exist are skipped.
    fn add(&mut self, path: &Path, access: BitFlags<AccessFs>) -> Result<(), RulesetError> {
        let Ok(descriptor) = PathFd::new(path) else {
            return Ok(());
        };
        // Directory rights are rejected on files.
        let access = if path.is_dir() {
            access
        } else {
            access
                & (AccessFs::Execute
                    | AccessFs::ReadFile
                    | AccessFs::WriteFile
                    | AccessFs::Truncate)
        };
        if access.is_empty() {
            return Ok(());
        }
        (&mut self.ruleset).add_rule(PathBeneath::new(descriptor, access))?;
        Ok(())
    }

    /// Like [`Self::add`], but leaves the API's state out. Landlock cannot
    /// subtract a subtree, so a directory that contains protected paths is
    /// granted entry by entry.
    fn grant(&mut self, path: &Path, access: BitFlags<AccessFs>) -> Result<(), RulesetError> {
        let Ok(path) = path.canonicalize() else {
            return Ok(());
        };
        if self.protected.iter().any(|p| path.starts_with(p)) {
            return Ok(());
        }
        if !self.protected.iter().any(|p| p.starts_with(&path)) {
            return self.add(&path, access);
        }
        let Ok(entries) = std::fs::read_dir(&path) else {
            return Ok(());
        };
        for entry in entries.filter_map(Result::ok) {
            // A link grants nothing by itself, and following it here could
            // widen the sandbox beyond this root.
            if entry.file_type().is_ok_and(|kind| !kind.is_symlink()) {
                self.grant(&entry.path(), access)?;
            }
        }
        Ok(())
    }
}

/// Directories too wide to open just because a program sits directly in them.
fn is_broad_directory(dir: &Path) -> bool {
    const BROAD: &[&str] = &[
        "/", "/home", "/root", "/var", "/var/lib", "/tmp", "/var/tmp", "/run", "/srv", "/mnt",
        "/media",
    ];
    BROAD.iter().any(|b| dir == Path::new(b))
        || dir.parent() == Some(Path::new("/home"))
        || env::var_os("HOME").is_some_and(|home| dir == Path::new(&home))
}

/// The interpreter named by a script's `#!` line.
fn interpreter(script: &Path, search_path: &OsStr) -> Option<PathBuf> {
    let mut head = [0u8; 256];
    let read = std::fs::File::open(script).ok()?.read(&mut head).ok()?;
    let line = head[..read]
        .strip_prefix(b"#!")?
        .split(|&b| b == b'\n')
        .next()?;
    let line = std::str::from_utf8(line).ok()?;
    let mut words = line.split_whitespace();
    let program = Path::new(words.next()?);
    if program.file_name() != Some(OsStr::new("env")) {
        return Some(program.to_path_buf());
    }
    let name = words.find(|w| !w.starts_with('-') && !w.contains('='))?;
    env::split_paths(search_path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// What a CLI needs to start: its resolved executable, the Node package tree it
/// belongs to, and its script interpreter. Each entry says whether the whole
/// containing directory is needed.
fn program_paths(binary: &Path, search_path: &OsStr) -> Vec<(PathBuf, bool)> {
    let Ok(resolved) = binary.canonicalize() else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    if let Some(interpreter) = interpreter(&resolved, search_path) {
        if let Ok(interpreter) = interpreter.canonicalize() {
            paths.push((interpreter, true));
        }
    }
    // A Node CLI loads sibling packages, including native vendor binaries.
    let modules = resolved
        .ancestors()
        .filter(|a| a.file_name() == Some(OsStr::new("node_modules")))
        .last();
    if let Some(modules) = modules {
        paths.push((modules.to_path_buf(), false));
    }
    paths.push((resolved, true));
    paths
}

/// [`program_paths`], limited when the program lives in the CLI home. The CLI
/// can rewrite anything there, so a replaced link or `#!` line must not widen
/// the next run's sandbox; interpreters below the system roots stay readable.
fn granted_program_paths(home: &Path, binary: &Path, search_path: &OsStr) -> Vec<(PathBuf, bool)> {
    let mut paths = program_paths(binary, search_path);
    let real_home = resolve_path(home);
    let in_home = |path: &Path| path.starts_with(&real_home);
    if binary.starts_with(home) || in_home(binary) || in_home(&resolve_path(binary)) {
        paths.retain(|(path, _)| in_home(path));
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_ports_and_states() {
        assert_eq!(SandboxMode::parse(None), SandboxMode::Auto);
        assert_eq!(SandboxMode::parse(Some(" AUTO ")), SandboxMode::Auto);
        assert_eq!(SandboxMode::parse(Some("off")), SandboxMode::Off);
        assert_eq!(SandboxMode::parse(Some("required")), SandboxMode::Required);
        assert_eq!(SandboxMode::parse(Some("requried")), SandboxMode::Required);
        assert_eq!(parse_ports(None), [443]);
        assert_eq!(parse_ports(Some("53, 8443,443,0,x,70000")), [443, 53, 8443]);

        let mut config = SandboxConfig::new(SandboxMode::Auto);
        for (abi, seccomp, state) in [
            (0, false, SandboxState::Unavailable),
            (0, true, SandboxState::Partial),
            (3, true, SandboxState::Partial),
            (5, true, SandboxState::Partial),
            (6, false, SandboxState::Partial),
            (6, true, SandboxState::Enforced),
            (9, true, SandboxState::Enforced),
        ] {
            config.kernel_abi = abi;
            config.seccomp = seccomp;
            assert_eq!(config.state(), state, "ABI {abi}, seccomp {seccomp}");
        }
        config.mode = SandboxMode::Off;
        assert_eq!(config.state(), SandboxState::Off);
    }

    #[test]
    fn a_home_that_overlaps_api_state_is_refused() {
        let root = env::temp_dir().join(format!("af-sandbox-home-{}", uuid::Uuid::new_v4()));
        let data = root.join("data");
        let secrets = root.join("etc");
        std::fs::create_dir_all(data.join("ai-cli")).unwrap();
        std::fs::create_dir_all(&secrets).unwrap();
        std::os::unix::fs::symlink(&data, root.join("link")).unwrap();
        let mut config = SandboxConfig::new(SandboxMode::Off);
        config.protected = ProtectedPaths {
            state: vec![data.clone(), data.join("aetherflow.sqlite")],
            secrets: vec![secrets.clone()],
        };
        // Inside the data directory is the packaged layout.
        config.check_home(&data.join("ai-cli")).unwrap();
        config.check_home(&root.join("elsewhere")).unwrap();
        for home in [
            data.clone(),
            root.clone(),
            PathBuf::from("/"),
            root.join("link"),
            data.join("aetherflow.sqlite"),
            secrets.clone(),
            secrets.join("ai"),
        ] {
            let error = config.check_home(&home).unwrap_err();
            assert_eq!(error.kind, CliErrorKind::Failed, "{}", home.display());
            assert!(
                error.message.contains("AF_AI_CLI_HOME"),
                "{}",
                error.message
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn program_paths_cover_node_packages_and_interpreters() {
        let root = env::temp_dir().join(format!("af-sandbox-bin-{}", uuid::Uuid::new_v4()));
        let script = root.join("lib/node_modules/@vendor/cli/bin/cli.js");
        let node = root.join("bin/node");
        for path in [&script, &node] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        std::fs::write(&script, "#!/usr/bin/env node\n").unwrap();
        std::fs::write(&node, "").unwrap();
        let paths = program_paths(&script, root.join("bin").as_os_str());
        let root = root.canonicalize().unwrap();
        assert_eq!(
            paths,
            [
                (root.join("bin/node"), true),
                (root.join("lib/node_modules"), false),
                (root.join("lib/node_modules/@vendor/cli/bin/cli.js"), true),
            ]
        );
        assert!(is_broad_directory(Path::new("/home/someone")));
        assert!(!is_broad_directory(&root));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_program_in_the_writable_home_cannot_widen_the_sandbox() {
        let root = env::temp_dir().join(format!("af-sandbox-writable-{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        let outside = root.join("outside");
        for dir in [home.join("bin"), outside.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(outside.join("tool"), "").unwrap();
        // A rewritten `#!` line and a link leading out of the home.
        let script = home.join("bin/cli");
        std::fs::write(&script, format!("#!{}\n", outside.join("tool").display())).unwrap();
        let link = home.join("bin/link");
        std::os::unix::fs::symlink(outside.join("tool"), &link).unwrap();
        let path = OsStr::new("/usr/bin");
        let resolved = script.canonicalize().unwrap();
        assert_eq!(
            granted_program_paths(&home, &script, path),
            [(resolved, true)]
        );
        assert_eq!(granted_program_paths(&home, &link, path), []);
        // The same program installed outside the home keeps its grants.
        assert_eq!(
            granted_program_paths(&home, &outside.join("tool"), path).len(),
            1
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
