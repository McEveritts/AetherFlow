use super::admitted_snapshots::{package_definition, package_service_units};
use super::probe_command::run_bounded_probe_command;
use super::receipt_snapshots::{read_file_entry_bounded_nofollow, read_receipt_bounded_nofollow};
use af_release::lifecycle;
use std::{
    path::{Component, Path, PathBuf},
    time::Duration,
};

pub const MAX_VERSION_RECEIPT_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageReceiptReadOutcome {
    Found { path: String, content: String },
    Absent,
    NotAllowListed(String),
    UnknownPackage(String),
    UnsafeOrInvalid(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveRuntimeProbeOutcome {
    Verified(String),
    Failed(String),
    NotConfigured,
}

pub use LiveRuntimeProbeOutcome::Verified as Confirmed;

/// Debian Policy 5.6.1 package names (lowercase alphanumerics plus `+-.`,
/// starting with an alphanumeric, at most 128 bytes). Anything else, such as an
/// option, a path or a glob, must never reach `dpkg-query`.
pub(super) fn is_valid_debian_package_name(name: &str) -> bool {
    crate::SAFE_APT_PKG_NAME.is_match(name)
}

fn dpkg_query_program(env_cfg: &crate::PackageExecutionEnv) -> String {
    if let Some(root) = &env_cfg.fs_root {
        return [
            "usr/bin/dpkg-query",
            "usr/local/bin/dpkg-query",
            "bin/dpkg-query",
        ]
        .into_iter()
        .map(|rel| root.join(rel))
        .find(|p| p.exists())
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "dpkg-query".to_string());
    }
    if Path::new("/usr/bin/dpkg-query").exists() {
        "/usr/bin/dpkg-query".to_string()
    } else {
        "dpkg-query".to_string()
    }
}

enum DpkgQueryError {
    /// The name or the sandbox check failed, so nothing was executed.
    Refused(String),
    Failed(String),
}

/// Runs a sandboxed, bounded `dpkg-query -W` for one validated package name.
fn run_dpkg_query(
    apt_pkg: &str,
    format: &str,
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> Result<std::process::Output, DpkgQueryError> {
    if !is_valid_debian_package_name(apt_pkg) {
        return Err(DpkgQueryError::Refused(format!(
            "Refused dpkg-query probe for invalid Debian package name {apt_pkg:?}"
        )));
    }
    let program = dpkg_query_program(env_cfg);
    let mut args: Vec<String> = Vec::with_capacity(5);
    if let Some(root) = &env_cfg.fs_root {
        let dpkg_dir = root.join("var/lib/dpkg");
        if dpkg_dir.exists() {
            args.push(format!("--admindir={}", dpkg_dir.display()));
        }
    }
    args.extend(["-W", format, "--", apt_pkg].map(String::from));

    let mut cmd = std::process::Command::new(&program);
    crate::probe_metadata::configure_sandboxed_std_command(
        &mut cmd,
        Path::new(&program),
        &args,
        &crate::probe_metadata::ProbeSandboxSpec {
            drop_to_path_owner: true,
            fs_root: env_cfg.fs_root.clone(),
            package_user: Some(package_id.to_string()),
        },
    )
    .map_err(|err| {
        DpkgQueryError::Refused(format!(
            "Refused unsafe dpkg-query probe for '{apt_pkg}': {err}"
        ))
    })?;
    cmd.args(&args);
    run_bounded_probe_command(&mut cmd, Duration::from_secs(5)).map_err(|err| {
        DpkgQueryError::Failed(format!(
            "Package '{package_id}' failed to execute dpkg-query for '{apt_pkg}': {err}"
        ))
    })
}

/// Whether dpkg reports `apt_pkg` as installed (or installed and held).
fn dpkg_reports_installed(
    apt_pkg: &str,
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> bool {
    run_dpkg_query(apt_pkg, "-f=${Status}\n", package_id, env_cfg).is_ok_and(|output| {
        output.status.success()
            && matches!(
                String::from_utf8_lossy(&output.stdout).trim(),
                "install ok installed" | "hold ok installed"
            )
    })
}

pub fn has_prerelease_or_build(token: &str) -> bool {
    if let Some(pos) = token.find(['-', '+']) {
        token[pos + 1..]
            .chars()
            .any(|c| c.is_ascii_alphanumeric() || c == '-')
    } else {
        false
    }
}

pub fn has_prerelease_or_build_with_alnum(token: &str) -> bool {
    has_prerelease_or_build(token)
}

pub fn trim_version_token(raw_token: &str) -> &str {
    let mut s = raw_token.trim();
    loop {
        let trimmed_punct = s.trim_end_matches(['.', ',', ';', ':', ')', ']', '"', '\'']);
        if trimmed_punct.len() < s.len() {
            s = trimmed_punct;
            continue;
        }
        if s.ends_with('+') {
            s = s.trim_end_matches('+');
            continue;
        }
        if s.ends_with('-') && !has_prerelease_or_build(s) {
            s = s.trim_end_matches('-');
            continue;
        }
        break;
    }
    s
}

pub fn extract_version_token(raw: &str) -> String {
    static DOTTED_VERSION_RE: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(
        || {
            regex::Regex::new(r"(?i)(?:^|[\s(\[\x22'])(?:v)?((?:\d+:)?\d+\.\d+(?:\.\d+)*(?:(?:[-+~:][0-9A-Za-z.+~:-]*[0-9A-Za-z-])|[0-9A-Za-z.+~:-]*[0-9A-Za-z])?)")
            .unwrap()
        },
    );
    static DEFAULT_VERSION_RE: once_cell::sync::Lazy<regex::Regex> = once_cell::sync::Lazy::new(
        || {
            regex::Regex::new(r"(?i)(?:^|[\s(\[\x22'])(?:v)?((?:\d+:)?[0-9]+(?:(?:[-+~:][0-9A-Za-z.+~:-]*[0-9A-Za-z-])|[0-9A-Za-z.+~:-]*[0-9A-Za-z])?)")
            .unwrap()
        },
    );
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(caps) = DOTTED_VERSION_RE.captures(trimmed) {
        if let Some(m) = caps.get(1) {
            return trim_version_token(m.as_str()).to_string();
        }
    }
    for line in trimmed.lines() {
        let line_trim = line.trim();
        if let Some(caps) = DOTTED_VERSION_RE.captures(line_trim) {
            if let Some(m) = caps.get(1) {
                return trim_version_token(m.as_str()).to_string();
            }
        }
    }
    if let Some(caps) = DEFAULT_VERSION_RE.captures(trimmed) {
        if let Some(m) = caps.get(1) {
            return trim_version_token(m.as_str()).to_string();
        }
        if let Some(m) = caps.get(0) {
            return trim_version_token(m.as_str()).to_string();
        }
    }
    trim_version_token(trimmed).to_string()
}

fn find_package_git_dir(package_id: &str, env_cfg: &crate::PackageExecutionEnv) -> Option<PathBuf> {
    let lower = package_id.to_lowercase();
    let mut dirs = Vec::new();
    if lower == "calibreweb" {
        dirs.push("/opt/calibre-web".to_string());
    } else if lower == "tautulli" {
        dirs.push("/opt/Tautulli".to_string());
    }
    dirs.push(format!("/opt/{}/source", package_id));
    dirs.push(format!("/opt/{}/source", lower));
    dirs.push(format!("/opt/{}", package_id));
    dirs.push(format!("/opt/{}", lower));

    for dir_cand in dirs {
        if let Ok(resolved) = env_cfg.resolve_path(&dir_cand) {
            let git = resolved.join(".git");
            if git.exists() {
                return Some(git);
            }
        }
    }
    None
}

fn postprocess_live_version(
    package_id: &str,
    raw: String,
    env_cfg: &crate::PackageExecutionEnv,
) -> LiveRuntimeProbeOutcome {
    if package_id.eq_ignore_ascii_case("kasmvnc") {
        let rebase = |p: &str| {
            env_cfg
                .resolve_path(p)
                .unwrap_or_else(|_| std::path::PathBuf::from(p))
        };
        return match crate::probe_metadata::enrich_kasmvnc_portable_version(&raw, &rebase) {
            Ok(ver) => LiveRuntimeProbeOutcome::Verified(ver),
            Err(err) => LiveRuntimeProbeOutcome::Failed(err),
        };
    }
    if package_id.eq_ignore_ascii_case("nextcloud") {
        return LiveRuntimeProbeOutcome::Verified(
            crate::probe_metadata::normalize_nextcloud_version_string(&raw),
        );
    }
    LiveRuntimeProbeOutcome::Verified(raw)
}

pub fn probe_live_runtime_version(
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> LiveRuntimeProbeOutcome {
    if package_id.eq_ignore_ascii_case("piped") {
        let pkg = af_models::Package {
            name: package_id.to_string(),
            ..Default::default()
        };
        return probe_live_runtime_version_for_package(&pkg, env_cfg);
    }

    let pkg = match package_definition(package_id) {
        Ok(pkg) => pkg,
        Err(e) => {
            return LiveRuntimeProbeOutcome::Failed(format!(
                "Failed to load package definition for live probe: {}",
                e
            ));
        }
    };
    probe_live_runtime_version_for_package(&pkg, env_cfg)
}

pub fn probe_live_runtime_version_for_package(
    pkg: &af_models::Package,
    env_cfg: &crate::PackageExecutionEnv,
) -> LiveRuntimeProbeOutcome {
    let package_id = pkg.name.as_str();

    // 0. 3-repo live git probe for piped: check frontend, backend, and proxy sub-repos
    if package_id.eq_ignore_ascii_case("piped") {
        let find_git_dir = |primary_sub: &str, fallback_sub: &str| -> Option<std::path::PathBuf> {
            if let Ok(p) = env_cfg.resolve_path(primary_sub) {
                let git = p.join(".git");
                if git.exists() {
                    return Some(git);
                }
            }
            if let Ok(p) = env_cfg.resolve_path(fallback_sub) {
                let git = p.join(".git");
                if git.exists() {
                    return Some(git);
                }
            }
            None
        };

        let fe_dir = find_git_dir("/opt/piped/frontend", "/opt/piped");
        let be_dir = find_git_dir("/opt/piped/backend", "/opt/piped-backend");
        let pr_dir = find_git_dir("/opt/piped/proxy", "/opt/piped-proxy");

        let any_exists = fe_dir.is_some() || be_dir.is_some() || pr_dir.is_some();
        if any_exists {
            if let (Some(fe), Some(be), Some(pr)) = (fe_dir, be_dir, pr_dir) {
                if let (Ok(fe_hash), Ok(be_hash), Ok(pr_hash)) = (
                    crate::probe_metadata::resolve_git_head_commit_nofollow(&fe),
                    crate::probe_metadata::resolve_git_head_commit_nofollow(&be),
                    crate::probe_metadata::resolve_git_head_commit_nofollow(&pr),
                ) {
                    return LiveRuntimeProbeOutcome::Verified(format!(
                        "frontend:{fe_hash},backend:{be_hash},proxy:{pr_hash}"
                    ));
                } else {
                    return LiveRuntimeProbeOutcome::Failed(
                        "Piped pure-Rust .git/HEAD resolution failed for one or more sub-repos"
                            .into(),
                    );
                }
            } else {
                return LiveRuntimeProbeOutcome::Failed(
                    "Piped partial git checkouts detected: expected frontend, backend, and proxy"
                        .into(),
                );
            }
        } else {
            return LiveRuntimeProbeOutcome::Failed(
                "Piped git repositories missing: expected frontend, backend, and proxy in /opt/piped".into(),
            );
        }
    }

    // 0b. When the active channel spec tracks a git branch or commit scheme
    // (or the package declares a commit channel and its `.af-version` receipt
    // holds a 40-hex commit SHA), prefer `.git` HEAD (or let the caller fall
    // back to the verified receipt) over app-reported static version metadata
    // (e.g. dispatcharr `version.py`, pyload importlib metadata, jellyseerr
    // `package.json`, calibreweb `constants.py`).
    let commit_channel_declared = pkg.update_channels.values().any(|spec| {
        spec.update_source.eq_ignore_ascii_case("git")
            || spec.version_scheme.eq_ignore_ascii_case("commit")
    });
    let receipt_is_sha40 = commit_channel_declared
        && read_af_version_receipt(package_id, env_cfg).is_some_and(|r| {
            let t = r.trim();
            t.len() == 40 && t.bytes().all(|b| b.is_ascii_hexdigit())
        });
    let prefer_commit_probe = pkg.active_channel_spec.as_ref().is_some_and(|spec| {
        spec.update_source.eq_ignore_ascii_case("git")
            || spec.version_scheme.eq_ignore_ascii_case("commit")
    }) || receipt_is_sha40;
    if prefer_commit_probe
        && !package_id.eq_ignore_ascii_case("silo")
        && !package_id.eq_ignore_ascii_case("gitea")
        && !pkg.update_source.eq_ignore_ascii_case("gitea_nightly")
    {
        if let Some(git_dir) = find_package_git_dir(package_id, env_cfg) {
            return match crate::probe_metadata::resolve_git_head_commit_nofollow(&git_dir) {
                Ok(hash) if !hash.is_empty() => LiveRuntimeProbeOutcome::Verified(hash),
                Ok(_) => LiveRuntimeProbeOutcome::Failed("Git HEAD resolved to empty hash".into()),
                Err(e) => LiveRuntimeProbeOutcome::Failed(format!(
                    "Failed to resolve .git/HEAD cleanly: {}",
                    e
                )),
            };
        }
        return LiveRuntimeProbeOutcome::NotConfigured;
    }

    let is_apt = pkg.update_source.eq_ignore_ascii_case("apt");
    let is_apt_remote_or_grafana = pkg.update_source.eq_ignore_ascii_case("apt_remote")
        || pkg.update_source.eq_ignore_ascii_case("grafana");
    let fallback_sandbox_spec = crate::probe_metadata::ProbeSandboxSpec {
        drop_to_path_owner: true,
        fs_root: env_cfg.fs_root.clone(),
        package_user: Some(package_id.to_string()),
    };

    let is_cat_receipt = pkg.version_command.len() == 2
        && pkg.version_command[0] == "cat"
        && pkg.version_command[1].ends_with("/.af-version");

    if is_apt || (is_apt_remote_or_grafana && !pkg.update_package.trim().is_empty()) {
        let apt_pkg = if !pkg.update_package.trim().is_empty() {
            pkg.update_package.trim()
        } else {
            package_id
        };
        let dpkg_outcome = match run_dpkg_query(
            apt_pkg,
            "-f=${db:Status-Status} ${Version}\n",
            package_id,
            env_cfg,
        ) {
            Ok(output) if output.status.success() => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if let Some(ver) =
                    af_release::lifecycle::parse_installed_dpkg_status_version(&stdout)
                {
                    postprocess_live_version(package_id, ver.to_string(), env_cfg)
                } else {
                    LiveRuntimeProbeOutcome::Failed(format!(
                        "Package '{}' APT package '{}' is not in installed dpkg state or has invalid version (output: '{}')",
                        package_id,
                        apt_pkg,
                        stdout.trim()
                    ))
                }
            }
            Ok(output) => LiveRuntimeProbeOutcome::Failed(format!(
                "Package '{}' APT dpkg-query for '{}' exited with status: {}",
                package_id, apt_pkg, output.status
            )),
            Err(DpkgQueryError::Refused(e)) => return LiveRuntimeProbeOutcome::Failed(e),
            Err(DpkgQueryError::Failed(e)) => LiveRuntimeProbeOutcome::Failed(e),
        };
        if matches!(dpkg_outcome, LiveRuntimeProbeOutcome::Verified(_))
            || is_apt
            || pkg.version_command.is_empty()
            || is_cat_receipt
        {
            return dpkg_outcome;
        }
    }

    if !pkg.version_command.is_empty() && !is_cat_receipt {
        let rebase_static = |raw: &str| {
            env_cfg
                .resolve_path(raw)
                .unwrap_or_else(|_| std::path::PathBuf::from(raw))
        };
        if let Some(static_res) = crate::probe_metadata::extract_static_package_version(
            package_id,
            &pkg.version_command,
            &rebase_static,
        ) {
            return match static_res {
                Ok(ver) if !ver.is_empty() => postprocess_live_version(package_id, ver, env_cfg),
                Ok(_) => LiveRuntimeProbeOutcome::Failed(
                    "Static version probe returned empty version".into(),
                ),
                Err(e) => LiveRuntimeProbeOutcome::Failed(e),
            };
        }

        let prog = &pkg.version_command[0];
        let args = &pkg.version_command[1..];
        let prog_to_run = if package_id == "rclone" && prog == crate::package_executor::RCLONE_BIN {
            match crate::probe_metadata::rclone_version_program(env_cfg.fs_root.as_deref()) {
                Ok(path) => path.to_string_lossy().into_owned(),
                Err(err) => return LiveRuntimeProbeOutcome::Failed(err),
            }
        } else if let Ok(resolved_prog) = env_cfg.resolve_path(prog) {
            if resolved_prog.exists() {
                resolved_prog.to_string_lossy().to_string()
            } else {
                prog.clone()
            }
        } else if let Some(root) = &env_cfg.fs_root {
            let mut found = None;
            for bin_dir in ["usr/bin", "usr/local/bin", "bin"] {
                let candidate = root.join(bin_dir).join(prog);
                if candidate.exists() {
                    found = Some(candidate.to_string_lossy().to_string());
                    break;
                }
            }
            found.unwrap_or_else(|| prog.clone())
        } else {
            prog.clone()
        };

        let sanitized_args = crate::probe_metadata::sanitize_probe_shell_args(
            std::path::Path::new(&prog_to_run),
            args,
        );
        let mut cmd = std::process::Command::new(&prog_to_run);
        cmd.args(&sanitized_args);
        let sandbox_spec = crate::probe_metadata::ProbeSandboxSpec {
            drop_to_path_owner: true,
            fs_root: env_cfg.fs_root.clone(),
            package_user: Some(package_id.to_string()),
        };
        if let Err(err) = crate::probe_metadata::configure_sandboxed_std_command(
            &mut cmd,
            std::path::Path::new(&prog_to_run),
            &sanitized_args,
            &sandbox_spec,
        ) {
            return LiveRuntimeProbeOutcome::Failed(format!(
                "Refused unsafe version probe command '{}': {}",
                prog_to_run, err
            ));
        }

        match run_bounded_probe_command(&mut cmd, Duration::from_secs(5)) {
            Ok(output) => {
                if output.status.success() {
                    let combined = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let mut extracted = if !pkg.version_regex.is_empty() {
                        if let Ok(re) = regex::Regex::new(&pkg.version_regex) {
                            re.captures(&combined)
                                .and_then(|cap| {
                                    cap.get(1)
                                        .or_else(|| cap.get(0))
                                        .map(|m| m.as_str().trim().to_string())
                                })
                                .unwrap_or_default()
                        } else {
                            extract_version_token(combined.lines().next().unwrap_or("").trim())
                        }
                    } else {
                        extract_version_token(combined.lines().next().unwrap_or("").trim())
                    };
                    if let Some(stripped) = extracted
                        .strip_prefix('v')
                        .or_else(|| extracted.strip_prefix('V'))
                    {
                        if stripped.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                            extracted = stripped.to_string();
                        }
                    }
                    if !extracted.is_empty() {
                        return postprocess_live_version(package_id, extracted, env_cfg);
                    } else {
                        return LiveRuntimeProbeOutcome::Failed(
                            "Version command produced no output matching regex".into(),
                        );
                    }
                } else {
                    return LiveRuntimeProbeOutcome::Failed(format!(
                        "Version command exited with status: {}",
                        output.status
                    ));
                }
            }
            Err(e) => {
                return LiveRuntimeProbeOutcome::Failed(format!(
                    "Failed to execute version command '{}': {}",
                    prog_to_run, e
                ));
            }
        }
    }

    // 2. Live git `rev-parse HEAD` in `/opt/<pkg>/source` or `/opt/<pkg>` (e.g. invidious, git packages).
    // Piped (multi-repo) and Silo (OCI-extracted binary without a .git checkout) are verified via receipts + runtime evidence.
    if !package_id.eq_ignore_ascii_case("piped") && !package_id.eq_ignore_ascii_case("silo") {
        let is_git_package = pkg.update_source.eq_ignore_ascii_case("git_tags")
            || pkg.update_source.eq_ignore_ascii_case("git")
            || !pkg.update_repo_url.is_empty();

        if let Some(git_dir) = find_package_git_dir(package_id, env_cfg) {
            match crate::probe_metadata::resolve_git_head_commit_nofollow(&git_dir) {
                Ok(hash) if !hash.is_empty() => return LiveRuntimeProbeOutcome::Verified(hash),
                Ok(_) => {
                    return LiveRuntimeProbeOutcome::Failed(
                        "Git HEAD resolved to empty hash".into(),
                    )
                }
                Err(e) => {
                    return LiveRuntimeProbeOutcome::Failed(format!(
                        "Failed to resolve .git/HEAD cleanly: {}",
                        e
                    ))
                }
            }
        } else if is_git_package {
            return LiveRuntimeProbeOutcome::Failed(format!(
                "Package '{}' has git update source, but no valid git checkout exists in /opt",
                package_id
            ));
        }
    }

    // 3. Binary or dpkg version (non-APT packages such as local .deb installs)
    let mut dpkg_names: Vec<&str> = Vec::new();
    for name in [&pkg.update_package, &pkg.name, &pkg.service_name] {
        if is_valid_debian_package_name(name) && !dpkg_names.contains(&name.as_str()) {
            dpkg_names.push(name);
        }
    }

    for name in dpkg_names {
        if let Ok(output) = run_dpkg_query(
            name,
            "-f=${db:Status-Status} ${Version}\n",
            package_id,
            env_cfg,
        ) {
            if output.status.success() {
                let stdout = String::from_utf8_lossy(&output.stdout);
                if let Some(ver) =
                    af_release::lifecycle::parse_installed_dpkg_status_version(&stdout)
                {
                    return postprocess_live_version(package_id, ver.to_string(), env_cfg);
                }
            }
        }
    }

    // If dpkg-query didn't find the package, check if an executable binary exists on disk
    let mut candidate_progs = Vec::new();
    if !pkg.update_package.is_empty() {
        candidate_progs.push(pkg.update_package.clone());
    }
    candidate_progs.push(package_id.to_string());
    candidate_progs.push(pkg.name.clone());

    static VERSION_TOKEN_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)(?:^|[\s(\[\x22'])(?:v)?((?:[0-9]+:)?[0-9]+\.[0-9]+(?:\.[0-9]+)*(?:~[0-9A-Za-z.+~_-]+)?(?:-[0-9A-Za-z.+~_-]+)?(?:\+[0-9A-Za-z.+~_-]+)?|\b[0-9a-f]{7,40}\b)"
        )
        .expect("valid version regex")
    });
    for prog_cand in &candidate_progs {
        let bin_path = if let Some(root) = &env_cfg.fs_root {
            let mut found = None;
            for dir in ["usr/bin", "usr/local/bin", "bin", "opt"] {
                let p = root.join(dir).join(prog_cand);
                if p.is_file() {
                    found = Some(p);
                    break;
                }
            }
            found
        } else {
            let mut found = None;
            for dir in ["/usr/bin", "/usr/local/bin", "/bin"] {
                let p = Path::new(dir).join(prog_cand);
                if p.is_file() {
                    found = Some(p);
                    break;
                }
            }
            found
        };

        if let Some(bin) = bin_path {
            let bin_args = vec!["--version".to_string()];
            let mut cmd = std::process::Command::new(&bin);
            if crate::probe_metadata::configure_sandboxed_std_command(
                &mut cmd,
                &bin,
                &bin_args,
                &fallback_sandbox_spec,
            )
            .is_err()
            {
                continue;
            }
            cmd.args(&bin_args);
            if let Ok(output) = run_bounded_probe_command(&mut cmd, Duration::from_secs(5)) {
                if output.status.success() {
                    let combined = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&output.stdout),
                        String::from_utf8_lossy(&output.stderr)
                    );
                    if let Some(cap) = VERSION_TOKEN_RE.captures(&combined) {
                        if let Some(m) = cap.get(1).or_else(|| cap.get(0)) {
                            let extracted = trim_version_token(m.as_str()).to_string();
                            if !extracted.is_empty() {
                                return LiveRuntimeProbeOutcome::Verified(extracted);
                            }
                        }
                    }
                }
            }
        }
    }

    LiveRuntimeProbeOutcome::NotConfigured
}

fn custom_package_receipt_dirs(package_id: &str) -> &'static [&'static str] {
    match package_id.to_ascii_lowercase().as_str() {
        "filebot" => &["/opt/filebot-node"],
        "listenarr" => &["/opt/Listenarr"],
        "paperless-ngx" => &["/opt/paperless"],
        "calibreweb" => &["/opt/calibre-web"],
        "tautulli" => &["/opt/Tautulli"],
        "sabnzbd" => &["/opt/SABnzbd"],
        "adguardhome" => &["/opt/AdGuardHome"],
        "emby" => &["/opt/emby-server"],
        "homeassistant" => &["/srv/homeassistant"],
        "lidarr" => &["/opt/Lidarr"],
        "nextcloud" => &["/var/www/nextcloud"],
        "ombi" => &["/opt/Ombi"],
        "prowlarr" => &["/opt/Prowlarr"],
        "radarr" => &["/opt/Radarr"],
        "sonarr" => &["/opt/Sonarr"],
        "uptimekuma" => &["/opt/uptime-kuma"],
        _ => &[],
    }
}

fn resolve_safe_receipt_path(
    env_cfg: &crate::PackageExecutionEnv,
    logical_path: &str,
) -> Result<PathBuf, String> {
    if !is_safe_logical_receipt_path(logical_path) {
        return Err(format!("unsafe receipt path '{logical_path}'"));
    }
    let resolved = env_cfg.resolve_readonly_path(logical_path);
    crate::package_executor::validate_filesystem_path(&resolved, env_cfg.fs_root.as_deref())
        .map_err(|e| e.to_string())?;
    Ok(resolved)
}

pub fn read_af_version_receipt(
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> Option<String> {
    if let Some(recipe) = crate::package_executor::get_declarative_recipe(package_id) {
        if let Some(vf) = crate::package_executor::recipe_version_file_logical_path(&recipe) {
            if let Ok(p) = resolve_safe_receipt_path(env_cfg, &vf)
                .or_else(|_| env_cfg.resolve_path(&vf).map_err(|e| e.to_string()))
            {
                if let Ok(Some(bytes)) = read_receipt_bounded_nofollow(&p) {
                    if let Ok(raw) = String::from_utf8(bytes) {
                        let t = raw.trim().to_string();
                        if !t.is_empty() {
                            return Some(t);
                        }
                    }
                }
            }
        }
    }
    let is_filebot = package_id.eq_ignore_ascii_case("filebot");
    for dir in custom_package_receipt_dirs(package_id) {
        let candidate = format!("{dir}/.af-version");
        if let Ok(p) = resolve_safe_receipt_path(env_cfg, &candidate) {
            if let Ok(Some(bytes)) = read_receipt_bounded_nofollow(&p) {
                if let Ok(raw) = String::from_utf8(bytes) {
                    let t = raw.trim().to_string();
                    if !t.is_empty() {
                        return Some(t);
                    }
                }
            }
        }
    }
    for prefix in ["/var/lib", "/etc", "/opt"] {
        if is_filebot && prefix == "/opt" {
            continue;
        }
        let candidate = format!("{}/{}/.af-version", prefix, package_id);
        if let Ok(p) = resolve_safe_receipt_path(env_cfg, &candidate) {
            if let Ok(Some(bytes)) = read_receipt_bounded_nofollow(&p) {
                if let Ok(raw) = String::from_utf8(bytes) {
                    let t = raw.trim().to_string();
                    if !t.is_empty() {
                        return Some(t);
                    }
                }
            }
        }
    }
    None
}

fn is_safe_logical_receipt_path(path: &str) -> bool {
    if !path.starts_with('/') || path.contains('\0') || path.contains("//") {
        return false;
    }
    let min_components =
        if path.starts_with("/opt/") || path.starts_with("/etc/") || path.starts_with("/srv/") {
            3
        } else if path.starts_with("/var/lib/") || path.starts_with("/var/www/") {
            4
        } else {
            return false;
        };
    let p = Path::new(path);
    let mut normal_count = 0usize;
    for comp in p.components() {
        match comp {
            Component::RootDir => {}
            Component::Normal(_) => normal_count += 1,
            Component::CurDir | Component::ParentDir | Component::Prefix(_) => return false,
        }
    }
    if normal_count < min_components {
        return false;
    }
    matches!(
        p.file_name().and_then(|n| n.to_str()),
        Some(".af-version") | Some(".af-components.json")
    )
}

pub fn allowlisted_package_receipt_paths(package_id: &str) -> Result<Vec<String>, String> {
    if !crate::SAFE_PKG_ID.is_match(package_id) || package_id.contains("..") {
        return Err(format!("invalid package identifier '{}'", package_id));
    }
    let pkg = package_definition(package_id)
        .map_err(|e| format!("unknown or unavailable package '{}': {}", package_id, e))?;

    static AF_VER_PATH_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(/[A-Za-z0-9_./-]*/\.(?:af-version|af-components\.json))")
            .expect("valid receipt path regex")
    });

    let is_filebot = pkg.name.eq_ignore_ascii_case("filebot");
    let mut paths = Vec::new();
    let mut push_unique = |cand: String| {
        if is_safe_logical_receipt_path(&cand) && !paths.contains(&cand) {
            paths.push(cand);
        }
    };

    for dir in custom_package_receipt_dirs(&pkg.name) {
        push_unique(format!("{dir}/.af-version"));
        push_unique(format!("{dir}/.af-components.json"));
    }
    if !is_filebot {
        push_unique(format!("/opt/{}/.af-version", pkg.name));
        push_unique(format!("/opt/{}/.af-components.json", pkg.name));
    }
    push_unique(format!("/var/lib/{}/.af-version", pkg.name));
    push_unique(format!("/var/lib/{}/.af-components.json", pkg.name));
    push_unique(format!("/etc/{}/.af-version", pkg.name));
    push_unique(format!("/etc/{}/.af-components.json", pkg.name));

    if let Some(recipe) = crate::package_executor::get_declarative_recipe(&pkg.name) {
        if let Some(vf) = crate::package_executor::recipe_version_file_logical_path(&recipe) {
            push_unique(vf);
        }
    }

    for token in pkg.version_command.iter().chain(
        pkg.update_channels
            .values()
            .flat_map(|c| c.version_command.iter()),
    ) {
        for cap in AF_VER_PATH_RE.captures_iter(token) {
            if let Some(m) = cap.get(1) {
                push_unique(m.as_str().to_string());
            }
        }
    }

    if is_filebot {
        paths.retain(|p| {
            !p.ends_with("/opt/filebot/.af-version")
                && !p.ends_with("/opt/filebot/.af-components.json")
        });
    }

    Ok(paths)
}

pub fn read_allowlisted_package_receipt(
    package_id: &str,
    requested_path: Option<&str>,
    env_cfg: &crate::PackageExecutionEnv,
) -> PackageReceiptReadOutcome {
    let allowlisted = match allowlisted_package_receipt_paths(package_id) {
        Ok(paths) => paths,
        Err(err) => return PackageReceiptReadOutcome::UnknownPackage(err),
    };

    let selected: Vec<String> = match requested_path {
        Some(raw_req) => {
            let Some(matched) = allowlisted
                .iter()
                .find(|allowed| allowed.as_str() == raw_req)
            else {
                return PackageReceiptReadOutcome::NotAllowListed(format!(
                    "receipt path '{}' is not allow-listed for package '{}'",
                    raw_req, package_id
                ));
            };
            vec![matched.clone()]
        }
        None => allowlisted,
    };

    for logical_path in selected {
        let resolved = match resolve_safe_receipt_path(env_cfg, &logical_path) {
            Ok(p) => p,
            Err(err) => {
                return PackageReceiptReadOutcome::UnsafeOrInvalid(format!(
                    "failed to resolve allow-listed receipt '{}': {}",
                    logical_path, err
                ));
            }
        };
        match read_file_entry_bounded_nofollow(&resolved, MAX_VERSION_RECEIPT_BYTES) {
            Ok(Some(state)) => match String::from_utf8(state.bytes) {
                Ok(content) => {
                    return PackageReceiptReadOutcome::Found {
                        path: logical_path,
                        content,
                    };
                }
                Err(err) => {
                    return PackageReceiptReadOutcome::UnsafeOrInvalid(format!(
                        "receipt '{}' is not valid UTF-8: {}",
                        logical_path, err
                    ));
                }
            },
            Ok(None) => continue,
            Err(err) => return PackageReceiptReadOutcome::UnsafeOrInvalid(err),
        }
    }

    PackageReceiptReadOutcome::Absent
}

fn is_regular_executable(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(meta) => {
            if !meta.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                (meta.permissions().mode() & 0o111) != 0
            }
            #[cfg(not(unix))]
            {
                true
            }
        }
        Err(_) => false,
    }
}

fn tokenize_systemd_command(cmd: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;

    for ch in cmd.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
        } else if ch == '\\' && !in_single {
            escaped = true;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch.is_whitespace() && !in_single && !in_double {
            if !current.is_empty() {
                tokens.push(current);
                current = String::new();
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

pub(super) fn validate_systemd_unit_runtime_evidence(
    content: &str,
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> bool {
    let mut working_dir: Option<PathBuf> = None;
    let mut exec_commands: Vec<String> = Vec::new();
    let mut current_section = String::new();

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            current_section = trimmed[1..trimmed.len() - 1].trim().to_string();
            continue;
        }
        if let Some((key, val)) = trimmed.split_once('=') {
            let key = key.trim();
            if key == "WorkingDirectory" {
                if current_section == "Service" {
                    let v = val.trim().trim_matches('"').trim_matches('\'');
                    if !v.is_empty() {
                        working_dir = Some(PathBuf::from(v));
                    }
                }
                continue;
            }
            if key == "ExecStart" {
                if current_section != "Service" {
                    // ExecStart outside [Service] is invalid in systemd service units. Fail closed immediately.
                    return false;
                }
                let rhs = val.trim();
                if rhs.is_empty() {
                    exec_commands.clear();
                } else {
                    exec_commands.push(rhs.to_string());
                }
                continue;
            }
        }
    }

    if exec_commands.is_empty() {
        return false;
    }

    for cmd in &exec_commands {
        let mut s = cmd.as_str().trim_start();
        while let Some(stripped) = s.strip_prefix(|c| matches!(c, '-' | '@' | '+' | '!' | ':')) {
            s = stripped.trim_start();
        }
        if s.is_empty() {
            return false;
        }
        let tokens = tokenize_systemd_command(s);
        if tokens.is_empty() {
            return false;
        }
        let exec_bin = &tokens[0];
        let resolved_bin = if exec_bin.starts_with('/') {
            let p_cand = env_cfg.resolve_path(exec_bin).ok();
            if let Some(ref p) = p_cand {
                if is_regular_executable(p) {
                    p_cand
                } else if is_regular_executable(Path::new(exec_bin)) {
                    Some(PathBuf::from(exec_bin))
                } else {
                    None
                }
            } else if is_regular_executable(Path::new(exec_bin)) {
                Some(PathBuf::from(exec_bin))
            } else {
                None
            }
        } else {
            let mut found = None;
            for dir in ["/usr/local/bin", "/usr/bin", "/bin"] {
                let full = format!("{}/{}", dir, exec_bin);
                if let Ok(p) = env_cfg.resolve_path(&full) {
                    if is_regular_executable(&p) {
                        found = Some(p);
                        break;
                    }
                }
                if is_regular_executable(Path::new(&full)) {
                    found = Some(PathBuf::from(full));
                    break;
                }
            }
            found
        };

        let Some(bin_path) = resolved_bin else {
            return false;
        };
        if !is_regular_executable(&bin_path) {
            return false;
        }

        let bin_name = Path::new(exec_bin)
            .file_name()
            .and_then(|f| f.to_str())
            .unwrap_or(exec_bin)
            .to_ascii_lowercase();

        let is_interpreter = matches!(
            bin_name.as_str(),
            "sh" | "bash"
                | "dash"
                | "zsh"
                | "env"
                | "python"
                | "python2"
                | "python3"
                | "node"
                | "nodejs"
                | "java"
                | "ruby"
                | "perl"
                | "php"
                | "dotnet"
        );

        if is_interpreter {
            let mut script_found = false;
            let mut has_c_flag = false;
            let mut c_command = None;

            let mut idx = 1;
            while idx < tokens.len() {
                let arg = &tokens[idx];
                if arg == "-c" {
                    has_c_flag = true;
                    if idx + 1 < tokens.len() {
                        c_command = Some(&tokens[idx + 1]);
                        idx += 2;
                        continue;
                    }
                } else if arg == "-jar" || arg == "-m" {
                    if idx + 1 < tokens.len() {
                        let target = &tokens[idx + 1];
                        let cand = if target.starts_with('/') {
                            env_cfg.resolve_path(target).ok()
                        } else if let Some(ref wd) = working_dir {
                            wd.join(target)
                                .to_str()
                                .and_then(|s| env_cfg.resolve_path(s).ok())
                        } else {
                            None
                        };
                        if let Some(target_p) = cand {
                            if !std::fs::symlink_metadata(&target_p)
                                .map(|m| m.file_type().is_file())
                                .unwrap_or(false)
                            {
                                return false;
                            }
                            script_found = true;
                        } else {
                            return false;
                        }
                        idx += 2;
                        continue;
                    }
                } else if !arg.starts_with('-') {
                    let cand = if arg.starts_with('/') {
                        env_cfg.resolve_path(arg).ok()
                    } else if let Some(ref wd) = working_dir {
                        wd.join(arg)
                            .to_str()
                            .and_then(|s| env_cfg.resolve_path(s).ok())
                    } else {
                        None
                    };
                    if let Some(target_p) = cand {
                        if !std::fs::symlink_metadata(&target_p)
                            .map(|m| m.file_type().is_file())
                            .unwrap_or(false)
                        {
                            return false;
                        }
                        script_found = true;
                        break;
                    }
                }
                idx += 1;
            }

            if !script_found {
                if has_c_flag {
                    let mut found_file = false;
                    if let Some(cmd_str) = c_command {
                        let c_tokens = tokenize_systemd_command(cmd_str);
                        for tok in &c_tokens {
                            if tok.starts_with('/') {
                                if let Ok(tp) = env_cfg.resolve_path(tok) {
                                    if std::fs::symlink_metadata(&tp)
                                        .map(|m| m.file_type().is_file())
                                        .unwrap_or(false)
                                    {
                                        found_file = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    if !found_file {
                        let mut app_has_exec = false;
                        for cand_dir in [
                            format!("/opt/{}", package_id),
                            format!("/opt/{}", package_id.to_lowercase()),
                        ] {
                            if let Ok(ap) = env_cfg.resolve_path(&cand_dir) {
                                if ap.is_dir() {
                                    if let Ok(entries) = std::fs::read_dir(&ap) {
                                        for entry in entries.flatten() {
                                            if is_regular_executable(&entry.path()) {
                                                app_has_exec = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                            if app_has_exec {
                                break;
                            }
                        }
                        if !app_has_exec {
                            return false;
                        }
                    }
                } else {
                    return false;
                }
            }
        }
    }

    true
}

fn is_executable_regular_file(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                (meta.permissions().mode() & 0o111) != 0
            }
            #[cfg(not(unix))]
            {
                true
            }
        }
        Err(_) => false,
    }
}

pub fn has_independent_runtime_evidence(
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> bool {
    let lower_id = package_id.to_lowercase();

    // 1. Installed systemd unit file for the package's systemd services or <pkg>.service
    let mut unit_candidates = vec![
        format!("{}.service", package_id),
        format!("{}.service", lower_id),
    ];
    if let Ok(units) = package_service_units(package_id) {
        for u in units {
            if lifecycle::is_activation_unit(&u) {
                continue;
            }
            let u_name = if u.ends_with(".service") {
                u
            } else {
                format!("{}.service", u)
            };
            if !unit_candidates.contains(&u_name) {
                unit_candidates.push(u_name);
            }
        }
    }
    for unit in &unit_candidates {
        for prefix in [
            "/etc/systemd/system",
            "/lib/systemd/system",
            "/usr/lib/systemd/system",
        ] {
            let unit_path = format!("{}/{}", prefix, unit);
            if let Ok(p) = env_cfg.resolve_path(&unit_path) {
                if let Ok(meta) = std::fs::metadata(&p) {
                    if meta.is_file() {
                        if let Ok(content) = std::fs::read_to_string(&p) {
                            if validate_systemd_unit_runtime_evidence(&content, package_id, env_cfg)
                            {
                                return true;
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Executable regular file at /usr/local/bin/<pkg>, /usr/bin/<pkg>, /bin/<pkg>, or inside /opt/<pkg>
    for prog in [package_id, &lower_id] {
        for dir in ["/usr/local/bin", "/usr/bin", "/bin"] {
            let bin_path = format!("{}/{}", dir, prog);
            if let Ok(p) = env_cfg.resolve_path(&bin_path) {
                if is_executable_regular_file(&p) {
                    return true;
                }
            }
        }
    }

    // Scan package install directories for executable regular files (excluding .af-*, *.lock, *.tmp, *.log, *.pid, *.bak)
    if lower_id == "nextcloud" {
        let vp = env_cfg.resolve_readonly_path("/var/www/nextcloud/version.php");
        if crate::package_executor::validate_filesystem_path(&vp, env_cfg.fs_root.as_deref())
            .is_ok()
            && std::fs::symlink_metadata(&vp)
                .map(|m| m.file_type().is_file())
                .unwrap_or(false)
        {
            return true;
        }
    }
    let mut scan_roots: Vec<String> =
        vec![format!("/opt/{}", package_id), format!("/opt/{}", lower_id)];
    for dir in custom_package_receipt_dirs(package_id) {
        let s = (*dir).to_string();
        if !scan_roots.contains(&s) {
            scan_roots.push(s);
        }
    }
    for root_dir in scan_roots {
        for opt_sub in [
            root_dir.clone(),
            format!("{}/bin", root_dir),
            format!("{}/.venv/bin", root_dir),
            format!("{}/current", root_dir),
            format!("{}/current/bin", root_dir),
        ] {
            let p = env_cfg.resolve_readonly_path(&opt_sub);
            if crate::package_executor::validate_filesystem_path(&p, env_cfg.fs_root.as_deref())
                .is_ok()
                && p.is_dir()
            {
                if let Ok(entries) = std::fs::read_dir(&p) {
                    for entry in entries.flatten() {
                        let fname = entry.file_name();
                        let fname_str = fname.to_string_lossy();
                        if fname_str.starts_with(".af-")
                            || fname_str.ends_with(".lock")
                            || fname_str.ends_with(".tmp")
                            || fname_str.ends_with(".log")
                            || fname_str.ends_with(".pid")
                            || fname_str.ends_with(".bak")
                        {
                            continue;
                        }
                        if is_executable_regular_file(&entry.path()) {
                            return true;
                        }
                    }
                }
            }
        }
    }

    // 3. When apt_package is configured, verified dpkg-query installed (or installed and held) status
    if let Ok(pkg) = package_definition(package_id) {
        let non_apt_package_field = matches!(
            pkg.update_source.trim().to_ascii_lowercase().as_str(),
            "pinned" | "retired" | "vendor" | "pypi"
        );
        if matches!(
            pkg.update_source.trim().to_ascii_lowercase().as_str(),
            "apt" | "apt_remote" | "grafana"
        ) || (!non_apt_package_field && !pkg.update_package.is_empty())
        {
            // Both names come from the catalog entry, never from the caller.
            let apt_name = if !pkg.update_package.is_empty() {
                &pkg.update_package
            } else {
                &pkg.name
            };
            if dpkg_reports_installed(apt_name, &pkg.name, env_cfg) {
                return true;
            }
        }
    }

    false
}

/// For Silo Server, `/opt/silo/.af-version` stores the canonical 40-char OCI commit SHA while
/// `/opt/silo/.af-image-version` stores the OCI `org.opencontainers.image.version` label (e.g. `build-3332`).
/// When an operator explicitly pins a `build-N` or SemVer tag, allow matching against that receipt
/// only after independent runtime evidence has already been verified.
pub fn silo_image_version_matches_target(
    package_id: &str,
    target: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> bool {
    if !package_id.eq_ignore_ascii_case("silo") {
        return false;
    }
    let Ok(path) = env_cfg.resolve_path("/opt/silo/.af-image-version") else {
        return false;
    };
    let Ok(Some(bytes)) = read_receipt_bounded_nofollow(&path) else {
        return false;
    };
    let Ok(raw) = String::from_utf8(bytes) else {
        return false;
    };
    let trimmed = raw.trim();
    let target_trimmed = target.trim();
    if trimmed.is_empty() || target_trimmed.is_empty() {
        return false;
    }
    if let (Some(a), Some(b)) = (
        trimmed.strip_prefix("build-"),
        target_trimmed.strip_prefix("build-"),
    ) {
        if !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && a == b {
            return true;
        }
    }
    af_release::lifecycle::versions_match_target(trimmed, target_trimmed)
}

pub fn resolve_verified_installed_version(
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
) -> Option<String> {
    resolve_verified_installed_version_with_prober(
        package_id,
        env_cfg,
        probe_live_runtime_version,
        read_af_version_receipt,
    )
}

#[allow(dead_code)]
pub fn resolve_verified_installed_version_for_package(
    pkg: &af_models::Package,
    env_cfg: &crate::PackageExecutionEnv,
) -> Option<String> {
    let package_id = pkg.name.as_str();
    let live_outcome = probe_live_runtime_version_for_package(pkg, env_cfg);
    let receipt_opt = read_af_version_receipt(package_id, env_cfg);
    let prefer_commit_probe = pkg.active_channel_spec.as_ref().is_some_and(|spec| {
        spec.update_source.eq_ignore_ascii_case("git")
            || spec.version_scheme.eq_ignore_ascii_case("commit")
    });
    let apt_compat_source = if matches!(
        pkg.update_source.trim().to_ascii_lowercase().as_str(),
        "apt" | "apt_remote" | "grafana"
    ) {
        "apt"
    } else {
        pkg.update_source.as_str()
    };

    match live_outcome {
        LiveRuntimeProbeOutcome::Failed(reason) => {
            if package_id.eq_ignore_ascii_case("gitea") && prefer_commit_probe {
                if let Some(receipt_ver) = receipt_opt {
                    if receipt_ver.len() == 40
                        && receipt_ver.bytes().all(|b| b.is_ascii_hexdigit())
                        && has_independent_runtime_evidence(package_id, env_cfg)
                    {
                        return Some(receipt_ver);
                    }
                }
            }
            tracing::warn!(
                package = %package_id,
                reason = %reason,
                "Configured live runtime probe failed; refusing to certify installed version"
            );
            None
        }
        LiveRuntimeProbeOutcome::Verified(live_ver) => {
            if let Some(receipt_ver) = receipt_opt {
                let direct_match =
                    af_release::lifecycle::versions_match_target(&receipt_ver, &live_ver)
                        || af_release::lifecycle::package_version_matches_target(
                            package_id,
                            &live_ver,
                            &receipt_ver,
                        );
                let apt_legacy_compat =
                    af_release::lifecycle::apt_receipt_matches_live_debian_revision(
                        apt_compat_source,
                        &receipt_ver,
                        &live_ver,
                    );
                let is_installed_nightly =
                    pkg.installed_channel.trim().eq_ignore_ascii_case("nightly")
                        || pkg.active_channel_spec.is_some()
                        || pkg.update_channel.trim().eq_ignore_ascii_case("nightly");
                if !direct_match && !apt_legacy_compat {
                    tracing::warn!(
                        package = %package_id,
                        live = %live_ver,
                        receipt = %receipt_ver,
                        "Live runtime probe disagrees with .af-version receipt; treating as stale receipt"
                    );
                    None
                } else if is_installed_nightly && direct_match && receipt_ver != live_ver {
                    Some(receipt_ver)
                } else {
                    Some(live_ver)
                }
            } else {
                Some(live_ver)
            }
        }
        LiveRuntimeProbeOutcome::NotConfigured => {
            if let Some(receipt_ver) = receipt_opt {
                if has_independent_runtime_evidence(package_id, env_cfg) {
                    Some(receipt_ver)
                } else {
                    tracing::warn!(
                        package = %package_id,
                        receipt = %receipt_ver,
                        "Refusing to certify package version based on receipt alone: no independent runtime evidence found on disk"
                    );
                    None
                }
            } else {
                None
            }
        }
    }
}

pub fn resolve_verified_installed_version_with_prober<FProbe, FReceipt>(
    package_id: &str,
    env_cfg: &crate::PackageExecutionEnv,
    probe_fn: FProbe,
    receipt_fn: FReceipt,
) -> Option<String>
where
    FProbe: Fn(&str, &crate::PackageExecutionEnv) -> LiveRuntimeProbeOutcome,
    FReceipt: Fn(&str, &crate::PackageExecutionEnv) -> Option<String>,
{
    let live_outcome = probe_fn(package_id, env_cfg);
    let receipt_opt = receipt_fn(package_id, env_cfg);

    match live_outcome {
        LiveRuntimeProbeOutcome::Failed(reason) => {
            tracing::warn!(
                package = %package_id,
                reason = %reason,
                "Configured live runtime probe failed; refusing to certify installed version"
            );
            None
        }
        LiveRuntimeProbeOutcome::Verified(live_ver) => {
            if let Some(receipt_ver) = receipt_opt {
                let pkg_def = package_definition(package_id).ok();
                let apt_legacy_compat = pkg_def
                    .as_ref()
                    .map(|pkg| {
                        let compat_source = if matches!(
                            pkg.update_source.trim().to_ascii_lowercase().as_str(),
                            "apt" | "apt_remote" | "grafana"
                        ) {
                            "apt"
                        } else {
                            pkg.update_source.as_str()
                        };
                        af_release::lifecycle::apt_receipt_matches_live_debian_revision(
                            compat_source,
                            &receipt_ver,
                            &live_ver,
                        )
                    })
                    .unwrap_or(false);
                let direct_match =
                    af_release::lifecycle::versions_match_target(&receipt_ver, &live_ver)
                        || af_release::lifecycle::package_version_matches_target(
                            package_id,
                            &live_ver,
                            &receipt_ver,
                        );
                let scoped_nightly = pkg_def.as_ref().is_some_and(|pkg| {
                    pkg.active_channel_spec.is_some()
                        || pkg.installed_channel.trim().eq_ignore_ascii_case("nightly")
                        || pkg.update_channel.trim().eq_ignore_ascii_case("nightly")
                });
                if !direct_match && !apt_legacy_compat {
                    tracing::warn!(
                        package = %package_id,
                        live = %live_ver,
                        receipt = %receipt_ver,
                        "Live runtime probe disagrees with .af-version receipt; treating as stale receipt"
                    );
                    None
                } else if direct_match
                    && receipt_ver != live_ver
                    && (scoped_nightly
                        || (package_id.eq_ignore_ascii_case("gitea")
                            && receipt_ver.len() == 40
                            && receipt_ver.bytes().all(|b| b.is_ascii_hexdigit()))
                        || (package_id.eq_ignore_ascii_case("notifiarr")
                            && receipt_ver.contains('~')
                            && !live_ver.contains('~'))
                        || (package_id.eq_ignore_ascii_case("netdata")
                            && receipt_ver.ends_with(".nightly")
                            && live_ver.ends_with("-nightly")))
                {
                    Some(receipt_ver)
                } else {
                    Some(live_ver)
                }
            } else {
                Some(live_ver)
            }
        }
        LiveRuntimeProbeOutcome::NotConfigured => {
            // Only use .af-version alone when package has independent app-specific runtime evidence on disk
            if let Some(receipt_ver) = receipt_opt {
                if has_independent_runtime_evidence(package_id, env_cfg) {
                    Some(receipt_ver)
                } else {
                    tracing::warn!(
                        package = %package_id,
                        receipt = %receipt_ver,
                        "Refusing to certify package version based on receipt alone: no independent runtime evidence found on disk"
                    );
                    None
                }
            } else {
                None
            }
        }
    }
}

#[cfg(all(test, unix))]
mod dpkg_query_tests {
    use super::*;
    use std::{env, fs, os::unix::fs::PermissionsExt};

    const HOSTILE_NAMES: [&str; 13] = [
        "--showformat=${Conffiles}",
        "--admindir=/tmp/evil",
        "-W",
        "../evil",
        "/etc/passwd",
        ";id",
        "$(id)",
        "two words",
        "line\nbreak",
        "jelly*",
        "jellyfin:amd64",
        "",
        " ",
    ];

    struct Fixture {
        root: PathBuf,
        env_cfg: crate::PackageExecutionEnv,
    }

    impl Fixture {
        /// A `dpkg-query` that records its arguments, one per line, and reports
        /// every package as installed at 1.2.3-1.
        fn new() -> Self {
            let root = env::temp_dir().join(format!("af-dpkg-query-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(root.join("usr/bin")).unwrap();
            let shim = root.join("usr/bin/dpkg-query");
            fs::write(
                &shim,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{}'\ncase \"$*\" in *'${{Status}}'*) echo 'install ok installed';; *) echo 'installed 1.2.3-1';; esac\n",
                    root.join("calls").display()
                ),
            )
            .unwrap();
            fs::set_permissions(&shim, fs::Permissions::from_mode(0o755)).unwrap();
            let env_cfg = crate::PackageExecutionEnv {
                fs_root: Some(root.clone()),
                ..Default::default()
            };
            Self { root, env_cfg }
        }

        fn calls(&self) -> String {
            fs::read_to_string(self.root.join("calls")).unwrap_or_default()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn apt_package(update_package: &str) -> af_models::Package {
        af_models::Package {
            name: "demo".into(),
            update_source: "apt".into(),
            update_package: update_package.into(),
            ..Default::default()
        }
    }

    #[test]
    fn debian_package_names_are_validated_strictly() {
        for name in HOSTILE_NAMES {
            assert!(!is_valid_debian_package_name(name), "accepted {name:?}");
        }
        assert!(!is_valid_debian_package_name("Jellyfin"));
        assert!(!is_valid_debian_package_name(&"a".repeat(129)));
        for name in ["jellyfin", "libstdc++6", "g++", "7zip", "python3.13-venv"] {
            assert!(is_valid_debian_package_name(name), "rejected {name:?}");
        }
    }

    #[test]
    fn hostile_names_never_reach_dpkg_query() {
        let _env = crate::ENV_TEST_MUTEX.blocking_lock();
        let fixture = Fixture::new();
        for name in HOSTILE_NAMES {
            assert!(matches!(
                run_dpkg_query(name, "-f=${Status}\n", "demo", &fixture.env_cfg),
                Err(DpkgQueryError::Refused(_))
            ));
            assert!(!dpkg_reports_installed(name, "demo", &fixture.env_cfg));
            // A blank update_package means "use the catalog name" instead.
            if !name.trim().is_empty() {
                assert!(matches!(
                    probe_live_runtime_version_for_package(&apt_package(name), &fixture.env_cfg),
                    LiveRuntimeProbeOutcome::Failed(_)
                ));
            }
        }
        assert_eq!(fixture.calls(), "", "dpkg-query was executed");
    }

    #[test]
    fn valid_names_are_queried_after_an_option_terminator() {
        let _env = crate::ENV_TEST_MUTEX.blocking_lock();
        let fixture = Fixture::new();
        assert!(dpkg_reports_installed(
            "libstdc++6",
            "demo",
            &fixture.env_cfg
        ));
        assert_eq!(fixture.calls(), "-W\n-f=${Status}\n\n--\nlibstdc++6\n");
        assert_eq!(
            probe_live_runtime_version_for_package(&apt_package("demo-server"), &fixture.env_cfg),
            LiveRuntimeProbeOutcome::Verified("1.2.3-1".into())
        );
        assert!(fixture.calls().ends_with("\n--\ndemo-server\n"));
    }

    #[test]
    fn runtime_evidence_queries_the_catalog_name_not_the_requested_one() {
        const NAME: &str = "package_lifecycle::version_probe::dpkg_query_tests::runtime_evidence_queries_the_catalog_name_not_the_requested_one";
        if env::var("AF_DPKG_QUERY_CHILD").as_deref() != Ok(NAME) {
            assert!(std::process::Command::new(env::current_exe().unwrap())
                .args(["--exact", NAME, "--nocapture"])
                .env("AF_DPKG_QUERY_CHILD", NAME)
                .status()
                .unwrap()
                .success());
            return;
        }
        let fixture = Fixture::new();
        let write_config = |update_package: &str| {
            for (variable, file, content) in [
                (
                    "AETHERFLOW_PACKAGES_CONFIG",
                    "packages.json",
                    serde_json::json!([{
                        "name": "demo", "label": "Demo", "description": "d",
                        "lock_file": "/install/.demo.lock", "category": "test"
                    }]),
                ),
                (
                    "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                    "automation.json",
                    serde_json::json!({"demo": {
                        "update_source": "apt", "update_package": update_package
                    }}),
                ),
            ] {
                let path = fixture.root.join(file);
                fs::write(&path, content.to_string()).unwrap();
                env::set_var(variable, path);
            }
        };

        write_config("--showformat=x");
        assert!(!has_independent_runtime_evidence("demo", &fixture.env_cfg));
        assert!(!has_independent_runtime_evidence(
            "--showformat=x",
            &fixture.env_cfg
        ));
        assert_eq!(fixture.calls(), "", "dpkg-query was executed");

        write_config("demo-server");
        assert!(has_independent_runtime_evidence("demo", &fixture.env_cfg));
        assert_eq!(fixture.calls(), "-W\n-f=${Status}\n\n--\ndemo-server\n");
    }
}
