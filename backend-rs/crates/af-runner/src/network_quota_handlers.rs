use super::*;

pub(crate) async fn handle_network(
    Json(req): Json<NetworkRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    if !network::is_allowed_action(&req.action) {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "disallowed network action".to_string(),
            }),
        );
    }

    match execute_network_action_local(&req).await {
        Ok(out) => (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output: out,
                error: String::new(),
            }),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: e.to_string(),
            }),
        ),
    }
}

pub async fn execute_network_action_local(req: &NetworkRunnerRequest) -> anyhow::Result<String> {
    network::execute(req).await
}

pub(crate) fn setdisk_script_candidates_with_root(
    exe_dir: Option<&Path>,
    running_as_root: bool,
) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("packages/system/setdisk"));
        candidates.push(dir.join("../packages/system/setdisk"));
    }
    candidates.extend([
        PathBuf::from("/opt/AetherFlow/current/packages/system/setdisk"),
        PathBuf::from("/opt/AetherFlow/packages/system/setdisk"),
        PathBuf::from("/usr/local/bin/AetherFlow/system/setdisk"),
    ]);
    if !running_as_root {
        candidates.extend([
            PathBuf::from("packages/system/setdisk"),
            PathBuf::from("../packages/system/setdisk"),
        ]);
    }
    candidates
}

pub fn resolve_setdisk_script_path() -> Option<PathBuf> {
    let running_as_root = runner_is_root();
    if let Ok(explicit) = env::var("AF_SETDISK_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if is_trusted_runner_target(&p, running_as_root) {
                return Some(p);
            }
        }
    }

    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    setdisk_script_candidates_with_root(exe_dir.as_deref(), running_as_root)
        .into_iter()
        .find(|c| is_trusted_runner_target(c, running_as_root))
}

/// Largest limit accepted, the same signed 64-bit byte range `setdisk` allows.
const MAX_QUOTA_BYTES: f64 = i64::MAX as f64;

pub fn parse_quota_size_to_1k_blocks(size_raw: &str) -> Option<(u64, u64)> {
    let trimmed = size_raw.trim().to_uppercase();
    if trimmed == "0" {
        return Some((0, 0));
    }
    let re = Regex::new(r"^([0-9]+(?:\.[0-9]+)?)\s*([KMGTPE]?)[B]?$").ok()?;
    let caps = re.captures(&trimmed)?;
    let num: f64 = caps.get(1)?.as_str().parse().ok()?;
    let exponent = match caps.get(2).map(|m| m.as_str()).unwrap_or("") {
        "" => 0,
        "K" => 1,
        "M" => 2,
        "G" => 3,
        "T" => 4,
        "P" => 5,
        "E" => 6,
        _ => return None,
    };
    let exact_bytes = num * 1024f64.powi(exponent);
    // A float cast saturates, which would turn an absurd size into a real limit.
    if exact_bytes > MAX_QUOTA_BYTES {
        return None;
    }
    let bytes = exact_bytes as u64;
    let blocks_1k = bytes.div_ceil(1024);
    Some((blocks_1k, bytes))
}

/// A username that is safe to pass to a privileged command as one argument.
///
/// The value is rebuilt from the characters [`quota::valid_username`] allows, so
/// it never starts with `-` and holds no whitespace, separator or control byte.
#[derive(Debug, Clone, PartialEq, Eq)]
struct QuotaUsername(String);

impl QuotaUsername {
    fn parse(raw: &str) -> Option<Self> {
        if !quota::valid_username(raw) {
            return None;
        }
        raw.bytes()
            .map(Self::allowed_char)
            .collect::<Option<String>>()
            .map(Self)
    }

    fn allowed_char(byte: u8) -> Option<char> {
        (byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
            .then(|| char::from(byte))
    }

    fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `setquota` could take this name for a UID. It reads decimal,
    /// octal and `0x` numbers, all of which start with a digit.
    fn could_be_read_as_uid(&self) -> bool {
        self.0.starts_with(|c: char| c.is_ascii_digit())
    }
}

/// The units the legacy `setdisk` script understands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetdiskUnit {
    Megabytes,
    Gigabytes,
    Terabytes,
}

/// A whole MB/GB/TB size, the only form the legacy `setdisk` script accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SetdiskSize {
    quantity: u64,
    unit: SetdiskUnit,
}

impl SetdiskSize {
    /// Returns `None` for any other size, which `setquota` handles directly.
    fn parse(raw: &str) -> Option<Self> {
        let (digits, suffix) = raw.split_at(raw.find(|c: char| !c.is_ascii_digit())?);
        let unit = match suffix.to_ascii_uppercase().as_str() {
            "MB" => SetdiskUnit::Megabytes,
            "GB" => SetdiskUnit::Gigabytes,
            "TB" => SetdiskUnit::Terabytes,
            _ => return None,
        };
        Some(Self {
            quantity: digits.parse().ok()?,
            unit,
        })
    }

    /// Formats the argument from the parsed number and a fixed unit.
    fn to_arg(self) -> String {
        let unit = match self.unit {
            SetdiskUnit::Megabytes => "MB",
            SetdiskUnit::Gigabytes => "GB",
            SetdiskUnit::Terabytes => "TB",
        };
        format!("{}{unit}", self.quantity)
    }
}

/// Returns the size to give the legacy `setdisk` script, or `None` when
/// `setquota` must be called directly.
///
/// The script only accepts whole MB/GB/TB, and it may read a name that starts
/// with a digit as a UID.
fn legacy_setdisk_size(username: &QuotaUsername, size: &str) -> Option<SetdiskSize> {
    SetdiskSize::parse(size).filter(|_| !username.could_be_read_as_uid())
}

/// `setdisk --username <user> --size <size> --json`
fn setdisk_command(script: &Path, username: &QuotaUsername, size: SetdiskSize) -> Command {
    let mut command = Command::new("bash");
    command
        .arg(script)
        .arg("--username")
        .arg(username.as_str())
        .arg("--size")
        .arg(size.to_arg())
        .arg("--json");
    command
}

/// `setdisk <user> <size>`, for script variants that expect positional arguments.
fn setdisk_positional_command(
    script: &Path,
    username: &QuotaUsername,
    size: SetdiskSize,
) -> Command {
    let mut command = Command::new(script);
    command.arg(username.as_str()).arg(size.to_arg());
    command
}

/// `setquota` for every mounted filesystem, with the same soft and hard limit.
fn setquota_command(username: &QuotaUsername, blocks_1k: u64) -> Command {
    let blocks = blocks_1k.to_string();
    let mut command = Command::new("setquota");
    // Without `--always-resolve`, a numeric name such as "1000" is taken as a UID
    // and the limit lands on whichever account owns it.
    command
        .args(["-u", "--always-resolve", "-a", "--"])
        .arg(username.as_str())
        .args([blocks.as_str(), blocks.as_str(), "0", "0"]);
    command
}

pub async fn execute_set_quota_local(username: &str, size: &str) -> anyhow::Result<String> {
    let Some(username) = QuotaUsername::parse(username) else {
        anyhow::bail!("invalid username format");
    };
    if !SAFE_QUOTA_SIZE.is_match(size) {
        anyhow::bail!("invalid size format");
    }
    let (blocks_1k, quota_bytes) = parse_quota_size_to_1k_blocks(size)
        .ok_or_else(|| anyhow::anyhow!("invalid quota size: {:?}", size))?;
    let applied = json!({
        "username": username.as_str(),
        "quota": size.trim().to_uppercase(),
        "quota_bytes": quota_bytes,
        "status": "applied"
    })
    .to_string();

    let dry_run = env::var("AETHERFLOW_QUOTA_DRY_RUN")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if dry_run || !cfg!(target_os = "linux") {
        return Ok(applied);
    }

    if let Some((script, setdisk_size)) =
        resolve_setdisk_script_path().zip(legacy_setdisk_size(&username, size))
    {
        let setdisk_cmd = setdisk_command(&script, &username, setdisk_size);
        let out = bounded_command::output(setdisk_cmd, Duration::from_secs(20), 64 * 1024).await;
        if let Ok(o) = out {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            );
            if o.status.success() {
                return Ok(combined.trim().to_string());
            }
            let positional_cmd = setdisk_positional_command(&script, &username, setdisk_size);
            if let Ok(o2) =
                bounded_command::output(positional_cmd, Duration::from_secs(20), 64 * 1024).await
            {
                if o2.status.success() {
                    return Ok(String::from_utf8_lossy(&o2.stdout).trim().to_string());
                }
            }
            anyhow::bail!("setdisk failed: {}", combined.trim());
        }
    }

    let command = setquota_command(&username, blocks_1k);
    let out = bounded_command::output(command, Duration::from_secs(20), 64 * 1024).await?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        anyhow::bail!("setquota failed: {}", combined.trim());
    }

    Ok(applied)
}

pub(crate) async fn handle_quota(
    Json(req): Json<QuotaRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    if !quota::valid_username(&req.username) {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid username format".to_string(),
            }),
        );
    }
    if !SAFE_QUOTA_SIZE.is_match(&req.size) || parse_quota_size_to_1k_blocks(&req.size).is_none() {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid size format".to_string(),
            }),
        );
    }

    match execute_set_quota_local(&req.username, &req.size).await {
        Ok(out) => (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output: out,
                error: String::new(),
            }),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: e.to_string(),
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(command: &Command) -> Vec<String> {
        let command = command.as_std();
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|part| part.to_str().unwrap().to_string())
            .collect()
    }

    #[test]
    fn quota_usernames_accept_host_accounts_and_reject_argument_injection() {
        for name in ["alice", "_svc", "web-01", "First.Last", "1000", "a"] {
            assert_eq!(QuotaUsername::parse(name).unwrap().as_str(), name);
        }
        let too_long = "a".repeat(65);
        for name in [
            "",
            "-a",
            "--help",
            ".hidden",
            "a..b",
            "a b",
            " alice",
            "alice\n",
            "alice\0",
            "alice;id",
            "$(id)",
            "`id`",
            "a|b",
            "a/b",
            "../root",
            "al\u{456}ce",
            too_long.as_str(),
        ] {
            assert_eq!(QuotaUsername::parse(name), None, "{name:?}");
        }
    }

    #[test]
    fn setdisk_sizes_are_rebuilt_from_the_parsed_number_and_a_fixed_unit() {
        for (raw, canonical) in [
            ("500GB", "500GB"),
            ("2tb", "2TB"),
            ("0010Mb", "10MB"),
            ("0GB", "0GB"),
        ] {
            assert_eq!(SetdiskSize::parse(raw).unwrap().to_arg(), canonical);
        }
        for raw in [
            "",
            "GB",
            "500",
            "500G",
            "500B",
            "1.5GB",
            "500 GB",
            "500GB\n",
            "500GB --help",
            "-5GB",
            "+5GB",
            "18446744073709551616MB",
        ] {
            assert_eq!(SetdiskSize::parse(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn quota_sizes_convert_to_blocks_and_refuse_overflow() {
        for (raw, expected) in [
            ("0", (0, 0)),
            ("1", (1, 1)),
            ("1025B", (2, 1025)),
            ("1.5K", (2, 1536)),
            ("2 gb", (2 << 20, 2 << 30)),
            ("4E", (1 << 52, 1 << 62)),
        ] {
            assert_eq!(parse_quota_size_to_1k_blocks(raw), Some(expected), "{raw}");
        }
        // The largest limit the API can store still converts.
        assert!(parse_quota_size_to_1k_blocks(&format!("{}B", i64::MAX)).is_some());
        let digits = "9".repeat(400);
        for raw in ["9E", "99999999TB", digits.as_str(), "-1", "1Z", "nan"] {
            assert_eq!(parse_quota_size_to_1k_blocks(raw), None, "{raw}");
        }
    }

    #[test]
    fn quota_commands_pass_only_canonical_arguments() {
        let username = QuotaUsername::parse("web-01").unwrap();
        let size = SetdiskSize::parse("0500gb").unwrap();
        let script = Path::new("/srv/setdisk");
        assert_eq!(
            argv(&setdisk_command(script, &username, size)),
            [
                "bash",
                "/srv/setdisk",
                "--username",
                "web-01",
                "--size",
                "500GB",
                "--json"
            ]
        );
        assert_eq!(
            argv(&setdisk_positional_command(script, &username, size)),
            ["/srv/setdisk", "web-01", "500GB"]
        );
        // Options end before the username, and a numeric name is never a UID.
        let username = QuotaUsername::parse("1000").unwrap();
        assert_eq!(
            argv(&setquota_command(&username, 1024)),
            [
                "setquota",
                "-u",
                "--always-resolve",
                "-a",
                "--",
                "1000",
                "1024",
                "1024",
                "0",
                "0"
            ]
        );
    }

    #[test]
    fn names_that_could_be_a_uid_never_reach_the_legacy_script() {
        for name in ["1000", "0x3e8", "01750", "7up"] {
            let username = QuotaUsername::parse(name).unwrap();
            assert_eq!(legacy_setdisk_size(&username, "500GB"), None, "{name}");
        }
        for name in ["alice", "_1000", "web-01"] {
            let username = QuotaUsername::parse(name).unwrap();
            assert!(legacy_setdisk_size(&username, "500GB").is_some(), "{name}");
            assert_eq!(legacy_setdisk_size(&username, "1.5GB"), None, "{name}");
        }
    }

    #[tokio::test]
    async fn quota_requests_with_unsafe_values_are_refused_before_any_command_runs() {
        for (case_idx, (acct, size)) in [
            ("--always-resolve", "1GB"),
            ("alice;id", "1GB"),
            ("alice", "1GB;id"),
            ("alice", "--size"),
            ("alice", "99999999TB"),
        ]
        .into_iter()
        .enumerate()
        {
            let (status, Json(response)) = handle_quota(Json(QuotaRunnerRequest {
                username: acct.into(),
                size: size.into(),
            }))
            .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "unsafe quota request case #{case_idx}"
            );
            assert!(!response.success);
            assert!(execute_set_quota_local(acct, size).await.is_err());
        }
    }
}
