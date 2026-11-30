//! The OS-level boundary around every CLI process: a Landlock ruleset and a
//! seccomp filter applied in the child between `fork` and `exec`.
//!
//! The vendor flags that disable tools are the first barrier. This one holds
//! when a CLI runs a local operation anyway: it can read system files and its
//! own installation, write only the CLI home and a few character devices, and
//! cannot reach the API's database, secrets or backups. Where the kernel
//! supports it, TCP is limited to the allowed ports and signals and abstract
//! unix sockets stay inside the sandbox. Landlock does not cover unix sockets
//! that have a path, resource limits, scheduling or process groups, so
//! [`super::seccomp`] restricts those. See `docs/flowai.md`.

use super::seccomp::{kernel_supports_filter, CliFilter};
use super::{CliError, CliErrorKind};
use landlock::{
    Access as _, AccessFs, AccessNet, BitFlags, NetPort, PathBeneath, PathFd, Ruleset,
    RulesetAttr as _, RulesetCreated, RulesetCreatedAttr as _, RulesetError, RulesetStatus, Scope,
    ABI,
};
use once_cell::sync::OnceCell;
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
/// The unit line that lets a systemd system call filter pass the sandbox calls.
const UNIT_FILTER_LINE: &str =
    "SystemCallFilter=landlock_create_ruleset landlock_add_rule landlock_restrict_self seccomp";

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

/// What the sandbox can use on this host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct KernelSupport {
    /// Landlock ABI of the kernel; 0 when Landlock is not usable.
    pub(crate) landlock_abi: i32,
    /// Whether the seccomp filter works on this kernel and architecture.
    pub(crate) seccomp: bool,
    /// A system call filter around the API kills a process that makes the
    /// sandbox calls, so nothing can be installed or even detected.
    pub(crate) blocked: bool,
}

impl KernelSupport {
    const BLOCKED: Self = Self {
        landlock_abi: 0,
        seccomp: false,
        blocked: true,
    };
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

/// Make every system call the sandbox needs, with arguments that change
/// nothing, and encode the result as an exit status. Runs in a forked child, so
/// it only makes system calls.
fn probe_calls() -> libc::c_int {
    let abi = detect_kernel_abi().min(0x0f);
    // SAFETY: both calls fail on the descriptor -1 before reading anything.
    unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            -1,
            1,
            std::ptr::null::<libc::c_void>(),
            0,
        );
        libc::syscall(libc::SYS_landlock_restrict_self, -1, 0);
    }
    abi | (libc::c_int::from(kernel_supports_filter()) << 4)
}

/// Probe in a throwaway child. A service filter such as systemd's
/// `SystemCallFilter=` kills the process that makes a filtered call, so probing
/// in the API itself could take the whole server down.
fn probe_kernel() -> std::io::Result<KernelSupport> {
    // SAFETY: the child only makes system calls and leaves through `_exit`, so
    // it needs no lock another thread may have held at the fork. `waitpid`
    // writes one status through a valid pointer.
    unsafe {
        let child = libc::fork();
        if child < 0 {
            return Err(std::io::Error::last_os_error());
        }
        if child == 0 {
            // A killed child must not leave a core dump of the API's memory.
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
            libc::_exit(probe_calls());
        }
        let mut status = 0;
        while libc::waitpid(child, &mut status, 0) < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error);
            }
        }
        Ok(if libc::WIFEXITED(status) {
            let code = libc::WEXITSTATUS(status);
            KernelSupport {
                landlock_abi: code & 0x0f,
                seccomp: code & 0x10 != 0,
                blocked: false,
            }
        } else {
            KernelSupport::BLOCKED
        })
    }
}

/// Filled by the first sandbox that needs it, so a host that never runs a CLI
/// never makes these calls.
static KERNEL: OnceCell<KernelSupport> = OnceCell::new();

fn host_support() -> KernelSupport {
    KERNEL
        .get_or_try_init(probe_kernel)
        .copied()
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "Could not check the AI CLI sandbox support");
            // Unknown support is no reason to run unconfined; the next use
            // checks again.
            KernelSupport::BLOCKED
        })
}

/// Whether this process has checked the kernel yet.
#[cfg(test)]
pub(crate) fn kernel_probed() -> bool {
    KERNEL.get().is_some()
}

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
    /// Tests set this to exercise other hosts; `None` asks the kernel when
    /// first needed.
    pub(crate) kernel: Option<KernelSupport>,
}

impl SandboxConfig {
    pub(crate) fn new(mode: SandboxMode) -> Self {
        Self {
            mode,
            ports: vec![DEFAULT_PORT],
            protected: ProtectedPaths::default(),
            kernel: None,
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

    /// Checks the kernel on first use; never call it while the sandbox is off.
    pub(crate) fn kernel(&self) -> KernelSupport {
        self.kernel.unwrap_or_else(host_support)
    }

    pub(crate) fn state(&self) -> SandboxState {
        if self.mode == SandboxMode::Off {
            return SandboxState::Off;
        }
        let KernelSupport {
            landlock_abi: abi,
            seccomp,
            blocked,
        } = self.kernel();
        if blocked || (abi < 1 && !seccomp) {
            SandboxState::Unavailable
        } else if abi >= FULL_ABI && seccomp {
            SandboxState::Enforced
        } else {
            SandboxState::Partial
        }
    }

    /// Whether `binary` sits in, or leads into, the home the CLI can write. The
    /// sandbox gives that tree no execute right.
    pub(super) fn blocks_program(&self, home: &Path, binary: &Path) -> bool {
        self.mode != SandboxMode::Off
            && (binary.starts_with(home) || resolve_path(binary).starts_with(resolve_path(home)))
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
        // `None` when the sandbox is off, which leaves the kernel unasked.
        let kernel = (state != SandboxState::Off).then(|| self.kernel());
        if state != SandboxState::Enforced {
            static WARNED: Once = Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    sandbox = state.as_str(),
                    support = ?kernel,
                    "The AI CLI sandbox is not fully enforced on this host"
                );
            });
        }
        let Some(kernel) = kernel else {
            return Ok(());
        };
        if kernel.blocked {
            return Err(CliError::trusted(
                CliErrorKind::Failed,
                format!(
                    "Refusing to start: the AI CLI sandbox cannot be set up, usually because a system call filter around AetherFlow blocks it. Add `{UNIT_FILTER_LINE}` to aetherflow-api.service and restart it."
                ),
            ));
        }
        if self.mode == SandboxMode::Required && state != SandboxState::Enforced {
            return Err(CliError::trusted(
                CliErrorKind::Failed,
                format!(
                    "AF_AI_CLI_SANDBOX requires full enforcement (Landlock ABI {FULL_ABI} or newer and a seccomp filter on x86_64 or aarch64), but this host provides Landlock ABI {} and {} seccomp filter",
                    kernel.landlock_abi,
                    if kernel.seccomp { "a" } else { "no" }
                ),
            ));
        }
        if state == SandboxState::Unavailable {
            return Ok(());
        }
        let build_failed = |error: &dyn std::fmt::Display| {
            CliError::failed(format!("Cannot build the AI CLI sandbox: {error}"))
        };
        let abi = kernel.landlock_abi;
        let ruleset = (abi >= 1)
            .then(|| self.ruleset(abi, home, binary, search_path))
            .transpose()
            .map_err(|error| build_failed(&error))?;
        let filter = kernel
            .seccomp
            .then(CliFilter::build)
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
        kernel_abi: i32,
        home: &Path,
        binary: &Path,
        search_path: &OsStr,
    ) -> Result<RulesetCreated, RulesetError> {
        let abi = match kernel_abi {
            ..=0 => ABI::Unsupported,
            1 => ABI::V1,
            2 => ABI::V2,
            3 => ABI::V3,
            4 => ABI::V4,
            5 => ABI::V5,
            _ => ABI::V6,
        };
        let mut ruleset = Ruleset::default().handle_access(AccessFs::from_all(abi))?;
        if kernel_abi >= 4 {
            // Only the listed ports are connectable; binding is always denied.
            ruleset = ruleset.handle_access(AccessNet::BindTcp | AccessNet::ConnectTcp)?;
        }
        if kernel_abi >= 6 {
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

        if kernel_abi >= 4 {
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
            config.kernel = Some(KernelSupport {
                landlock_abi: abi,
                seccomp,
                blocked: false,
            });
            assert_eq!(config.state(), state, "ABI {abi}, seccomp {seccomp}");
        }
        config.kernel = Some(KernelSupport::BLOCKED);
        assert_eq!(config.state(), SandboxState::Unavailable);
        // A blocked sandbox never runs a CLI unconfined, in either mode.
        for mode in [SandboxMode::Auto, SandboxMode::Required] {
            config.mode = mode;
            let error = config
                .apply(
                    &mut std::process::Command::new("/bin/true"),
                    &env::temp_dir().join("af-sandbox-blocked"),
                    Path::new("/bin/true"),
                    OsStr::new("/usr/bin"),
                )
                .unwrap_err();
            assert!(
                error.message.contains(UNIT_FILTER_LINE),
                "{}",
                error.message
            );
        }
        config.mode = SandboxMode::Off;
        assert_eq!(config.state(), SandboxState::Off);
    }

    #[test]
    fn the_packaged_unit_allows_the_sandbox_calls() {
        let unit = include_str!("../../../../../../deploy/systemd/aetherflow-api.service");
        let lines: Vec<&str> = unit.lines().collect();
        let base = lines
            .iter()
            .position(|line| *line == "SystemCallFilter=@system-service")
            .expect("the packaged filter");
        // A later allow line adds to the list; before it, it would start one.
        assert!(lines[base..].contains(&UNIT_FILTER_LINE), "{unit}");
    }

    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    #[test]
    fn a_killing_system_call_filter_does_not_take_the_probing_process_down() {
        use seccompiler::{apply_filter, BpfProgram, SeccompAction, SeccompFilter};
        let open = probe_kernel().unwrap();
        assert!(!open.blocked);
        assert_eq!(open.landlock_abi, detect_kernel_abi().min(0x0f));
        assert_eq!(open.seccomp, kernel_supports_filter());
        if !open.seccomp {
            eprintln!("SKIPPED: needs seccomp");
            return;
        }
        // What `SystemCallFilter=@system-service` does before systemd 257. The
        // filter covers this one thread and the child it forks.
        for call in [
            libc::SYS_landlock_create_ruleset,
            libc::SYS_landlock_add_rule,
            libc::SYS_landlock_restrict_self,
            libc::SYS_seccomp,
        ] {
            let blocked = std::thread::spawn(move || {
                let program: BpfProgram = SeccompFilter::new(
                    [(call, Vec::new())].into(),
                    SeccompAction::Allow,
                    SeccompAction::KillProcess,
                    std::env::consts::ARCH.try_into().unwrap(),
                )
                .unwrap()
                .try_into()
                .unwrap();
                apply_filter(&program).unwrap();
                probe_kernel().unwrap()
            })
            .join()
            .unwrap();
            assert!(blocked.blocked, "system call {call}");
        }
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
