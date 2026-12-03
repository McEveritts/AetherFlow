use super::extractors_services::extract_app_runtime_meta_local;
use crate::*;
use af_models::secret_zeroize::SecretString;

pub(crate) const DISPATCHARR_ADMIN_SCRIPT: &str = r#"import json
import sys
from django.contrib.auth import get_user_model
from django.db import transaction

payload = json.load(sys.stdin)
username = payload["username"]
password = payload["password"]
email = payload.get("email") or f"{username}@localhost"

with transaction.atomic():
    user, _ = get_user_model().objects.get_or_create(username=username)
    user.email = email
    user.user_level = 10
    user.is_staff = True
    user.is_superuser = True
    user.is_active = True
    user.set_password(password)
    user.save()
"#;

#[derive(Deserialize)]
pub(crate) struct DispatcharrCredentialsRequest {
    pub(crate) username: String,
    pub(crate) password: String,
}

impl Drop for DispatcharrCredentialsRequest {
    fn drop(&mut self) {
        let mut wiped = SecretString::new(std::mem::take(&mut self.password));
        wiped.zeroize();
    }
}

pub(crate) fn dispatcharr_credentials_command() -> Command {
    let mut command = Command::new("runuser");
    command
        .env_clear()
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
        )
        .env("HOME", "/opt/dispatcharr")
        .env("USER", "dispatcharr")
        .env("LOGNAME", "dispatcharr")
        .env("LANG", "C.UTF-8")
        .env("PYTHONNOUSERSITE", "1")
        .args([
            "-u",
            "dispatcharr",
            "--",
            "/bin/bash",
            "-ec",
            "set -a; source /etc/dispatcharr/dispatcharr.env; set +a; cd /opt/dispatcharr; exec /opt/dispatcharr/env/bin/python -E manage.py shell -c \"$1\"",
            "af-dispatcharr-sync",
            DISPATCHARR_ADMIN_SCRIPT,
        ]);
    command
}

#[derive(Serialize)]
struct DispatcharrCredentialsStdinPayload<'a> {
    username: &'a str,
    password: &'a str,
    email: &'a str,
}

pub(crate) fn dispatcharr_credentials_stdin_payload(
    username: &str,
    password: &str,
) -> Result<Vec<u8>, serde_json::Error> {
    let email = format!("{username}@localhost");
    let payload = DispatcharrCredentialsStdinPayload {
        username,
        password,
        email: &email,
    };
    let capacity = username
        .len()
        .saturating_mul(2)
        .saturating_add(password.len().saturating_mul(2))
        .saturating_add(email.len().saturating_mul(2))
        .saturating_add(64);
    let mut buf = Vec::with_capacity(capacity);
    if let Err(err) = serde_json::to_writer(&mut buf, &payload) {
        drop(af_models::secret_zeroize::SecretBytes::new(buf));
        return Err(err);
    }
    Ok(buf)
}

pub(crate) async fn handle_dispatcharr_credentials(
    Json(req): Json<DispatcharrCredentialsRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    let username = req.username.trim();
    if username.is_empty()
        || req.password.is_empty()
        || username.len() > 256
        || req.password.len() > 4096
        || username.contains('\0')
        || req.password.contains('\0')
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid Dispatcharr credentials".to_string(),
            }),
        );
    }
    if !Path::new("/opt/dispatcharr/manage.py").is_file() {
        return (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output: "Dispatcharr is not installed".to_string(),
                error: String::new(),
            }),
        );
    }
    let Ok(payload) = dispatcharr_credentials_stdin_payload(username, &req.password) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "Dispatcharr credential sync failed".to_string(),
            }),
        );
    };
    let result = bounded_command::output_with_stdin(
        dispatcharr_credentials_command(),
        payload,
        Duration::from_secs(20),
        64 * 1024,
    )
    .await;
    let success = matches!(result, Ok(out) if out.status.success());
    (
        if success {
            StatusCode::OK
        } else {
            StatusCode::INTERNAL_SERVER_ERROR
        },
        Json(RunnerResponse {
            success,
            output: String::new(),
            error: if success {
                String::new()
            } else {
                "Dispatcharr credential sync failed".to_string()
            },
        }),
    )
}

pub(crate) async fn handle_app_meta(
    Json(req): Json<AppMetaRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    if !SAFE_SCRIPT_NAME.is_match(&req.app_name) {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid application identifier".to_string(),
            }),
        );
    }
    let meta = extract_app_runtime_meta_local(&req.app_name);
    let output = serde_json::to_string(&meta)
        .unwrap_or_else(|_| "{\"api_key\":\"\",\"configured_port\":0}".to_string());

    (
        StatusCode::OK,
        Json(RunnerResponse {
            success: true,
            output,
            error: String::new(),
        }),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageVersionProbeRunnerRequest {
    pub package_id: String,
}

pub(crate) async fn handle_package_version_probe(
    Json(req): Json<PackageVersionProbeRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    package_version_response(req, false).await
}

pub(crate) async fn handle_verified_package_version(
    Json(req): Json<PackageVersionProbeRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    package_version_response(req, true).await
}

async fn package_version_response(
    req: PackageVersionProbeRunnerRequest,
    verify_receipt: bool,
) -> (StatusCode, Json<RunnerResponse>) {
    if !SAFE_SCRIPT_NAME.is_match(&req.package_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid package identifier".to_string(),
            }),
        );
    }
    let pkg_id = req.package_id;
    let outcome = tokio::task::spawn_blocking(move || {
        let env_cfg = package_executor::PackageExecutionEnv::default();
        if verify_receipt {
            use package_lifecycle::LiveRuntimeProbeOutcome::{Failed, Verified};
            return package_lifecycle::resolve_verified_installed_version(&pkg_id, &env_cfg)
                .map(Verified)
                .unwrap_or_else(|| Failed("Installed version could not be confirmed".into()));
        }
        package_lifecycle::probe_live_runtime_version(&pkg_id, &env_cfg)
    })
    .await;

    match outcome {
        Ok(package_lifecycle::LiveRuntimeProbeOutcome::Verified(ver)) => (
            StatusCode::OK,
            Json(RunnerResponse {
                success: true,
                output: ver,
                error: String::new(),
            }),
        ),
        Ok(package_lifecycle::LiveRuntimeProbeOutcome::Failed(err)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: err,
            }),
        ),
        Ok(package_lifecycle::LiveRuntimeProbeOutcome::NotConfigured) => (
            StatusCode::NOT_FOUND,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "no live version probe configured".to_string(),
            }),
        ),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: format!("probe task failed: {}", e),
            }),
        ),
    }
}

pub async fn probe_package_version_via_runner(package_id: &str) -> anyhow::Result<String> {
    request_package_version(package_id, "/v1/package/probe-version").await
}

pub async fn verified_package_version_via_runner(package_id: &str) -> anyhow::Result<String> {
    request_package_version(package_id, "/v1/package/verified-version").await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageReceiptReadRunnerRequest {
    pub package_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageReceiptReadResult {
    pub found: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PackageReceiptRunnerError {
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Unavailable(String),
}

pub(crate) async fn handle_package_receipt_read(
    Json(req): Json<PackageReceiptReadRunnerRequest>,
) -> (StatusCode, Json<RunnerResponse>) {
    if !SAFE_SCRIPT_NAME.is_match(&req.package_id) || req.package_id.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: "invalid package identifier".to_string(),
            }),
        );
    }

    let pkg_id = req.package_id;
    let requested_path = req.receipt_path;
    let outcome = tokio::task::spawn_blocking(move || {
        let env_cfg = package_executor::PackageExecutionEnv::default();
        package_lifecycle::read_allowlisted_package_receipt(
            &pkg_id,
            requested_path.as_deref(),
            &env_cfg,
        )
    })
    .await;

    match outcome {
        Ok(package_lifecycle::PackageReceiptReadOutcome::Found { path, content }) => {
            let payload = PackageReceiptReadResult {
                found: true,
                path: Some(path),
                content: Some(content),
            };
            match serde_json::to_string(&payload) {
                Ok(output) => (
                    StatusCode::OK,
                    Json(RunnerResponse {
                        success: true,
                        output,
                        error: String::new(),
                    }),
                ),
                Err(err) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: format!("failed to serialize receipt response: {}", err),
                    }),
                ),
            }
        }
        Ok(package_lifecycle::PackageReceiptReadOutcome::Absent) => {
            let payload = PackageReceiptReadResult {
                found: false,
                path: None,
                content: None,
            };
            match serde_json::to_string(&payload) {
                Ok(output) => (
                    StatusCode::OK,
                    Json(RunnerResponse {
                        success: true,
                        output,
                        error: String::new(),
                    }),
                ),
                Err(err) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(RunnerResponse {
                        success: false,
                        output: String::new(),
                        error: format!("failed to serialize receipt response: {}", err),
                    }),
                ),
            }
        }
        Ok(package_lifecycle::PackageReceiptReadOutcome::NotAllowListed(err)) => (
            StatusCode::FORBIDDEN,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: err,
            }),
        ),
        Ok(package_lifecycle::PackageReceiptReadOutcome::UnknownPackage(err)) => (
            StatusCode::BAD_REQUEST,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: err,
            }),
        ),
        Ok(package_lifecycle::PackageReceiptReadOutcome::UnsafeOrInvalid(err)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: err,
            }),
        ),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(RunnerResponse {
                success: false,
                output: String::new(),
                error: format!("receipt read task failed: {}", err),
            }),
        ),
    }
}

pub async fn read_package_receipt_via_runner(
    package_id: &str,
    receipt_path: Option<&str>,
) -> Result<Option<String>, PackageReceiptRunnerError> {
    let req = PackageReceiptReadRunnerRequest {
        package_id: package_id.to_string(),
        receipt_path: receipt_path.map(str::to_string),
    };
    let result = post_runner_json("/v1/package/read-receipt", &req, Duration::from_secs(5))
        .await
        .map_err(|err| PackageReceiptRunnerError::Unavailable(err.to_string()))?;
    if !result.success {
        return Err(PackageReceiptRunnerError::Rejected(
            if result.error.is_empty() {
                "runner receipt read rejected".to_string()
            } else {
                result.error
            },
        ));
    }
    let decoded: PackageReceiptReadResult =
        serde_json::from_str(&result.output).map_err(|err| {
            PackageReceiptRunnerError::Unavailable(format!(
                "invalid runner receipt response payload: {err}"
            ))
        })?;
    if decoded.found {
        Ok(decoded.content)
    } else {
        Ok(None)
    }
}

async fn request_package_version(package_id: &str, route: &str) -> anyhow::Result<String> {
    let req = PackageVersionProbeRunnerRequest {
        package_id: package_id.to_string(),
    };
    let result = post_runner_json(route, &req, Duration::from_secs(12)).await?;
    if !result.success {
        anyhow::bail!(
            "{}",
            if result.error.is_empty() {
                "runner version probe failed".to_string()
            } else {
                result.error
            }
        );
    }
    Ok(result.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatcharr_stdin_payload_encodes_literals_without_env_exposure() {
        let username = "user'\"$`\\";
        let password = "p'\"\\$(touch /tmp/not-executed)\npassword";
        let payload = dispatcharr_credentials_stdin_payload(username, password).unwrap();
        let decoded: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(decoded["username"].as_str(), Some(username));
        assert_eq!(decoded["password"].as_str(), Some(password));
        assert_eq!(
            decoded["email"].as_str(),
            Some(format!("{username}@localhost").as_str())
        );

        let command = dispatcharr_credentials_command();
        let std_cmd = command.as_std();
        let envs: HashMap<_, _> = std_cmd.get_envs().collect();
        assert_eq!(envs.len(), 6);
        assert!(!envs.contains_key(std::ffi::OsStr::new("AF_ADMIN_PASS")));
        assert!(!envs.contains_key(std::ffi::OsStr::new("AF_ADMIN_USER")));
        assert!(!envs.contains_key(std::ffi::OsStr::new("AF_ADMIN_EMAIL")));
        assert!(!envs.contains_key(std::ffi::OsStr::new("JWT_SECRET")));
        assert!(!envs.contains_key(std::ffi::OsStr::new("AES_MASTER_KEY")));
        assert!(DISPATCHARR_ADMIN_SCRIPT.contains("json.load(sys.stdin)"));
        assert!(!DISPATCHARR_ADMIN_SCRIPT.contains("AF_ADMIN_PASS"));
    }

    #[tokio::test]
    async fn dispatcharr_script_parses_stdin_json_via_output_with_stdin() {
        let username = "admin'\"$`\\";
        let password = "s3cr3t\"'$(id)\nline2";
        let payload = dispatcharr_credentials_stdin_payload(username, password).unwrap();
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args([
            "-c",
            "import json, sys; p = json.load(sys.stdin); print(json.dumps([p['username'], p['password'], p['email']]))",
        ]);
        let out = bounded_command::output_with_stdin(cmd, payload, Duration::from_secs(5), 4096)
            .await
            .unwrap();
        assert!(out.status.success());
        let parsed: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            parsed,
            vec![username, password, &format!("{username}@localhost")]
        );
    }

    #[test]
    fn allowlisted_receipt_paths_match_catalog_and_block_filebot_cli_path() {
        let notifiarr_paths =
            package_lifecycle::allowlisted_package_receipt_paths("notifiarr").unwrap();
        assert!(notifiarr_paths.contains(&"/var/lib/notifiarr/.af-version".to_string()));
        assert!(notifiarr_paths.contains(&"/var/lib/notifiarr/.af-components.json".to_string()));
        assert!(notifiarr_paths.contains(&"/opt/notifiarr/.af-version".to_string()));

        let tautulli_paths =
            package_lifecycle::allowlisted_package_receipt_paths("tautulli").unwrap();
        assert!(tautulli_paths.contains(&"/opt/Tautulli/.af-version".to_string()));

        let filebot_paths =
            package_lifecycle::allowlisted_package_receipt_paths("filebot").unwrap();
        assert!(filebot_paths.contains(&"/opt/filebot-node/.af-version".to_string()));
        assert!(!filebot_paths.contains(&"/opt/filebot/.af-version".to_string()));
        assert!(!filebot_paths.contains(&"/opt/filebot/.af-components.json".to_string()));

        assert!(package_lifecycle::allowlisted_package_receipt_paths("../etc").is_err());
        assert!(
            package_lifecycle::allowlisted_package_receipt_paths("nonexistent-pkg-999").is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn read_package_receipt_runner_endpoint_enforces_allowlist_nofollow_and_bounds() {
        use std::os::unix::fs::symlink;

        let _env_guard = ENV_TEST_MUTEX.lock().await;
        let saved_vars: Vec<(&str, Option<std::ffi::OsString>)> = [
            "AETHERFLOW_RUNNER_SOCK",
            "AETHERFLOW_FS_ROOT",
            "AETHERFLOW_INSTALL_ROOT",
            "AETHERFLOW_PACKAGES_CONFIG",
            "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
        ]
        .into_iter()
        .map(|k| (k, env::var_os(k)))
        .collect();
        for (k, _) in &saved_vars {
            env::remove_var(k);
        }

        let root = env::temp_dir().join(format!(
            "af-rcpt-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        fs::create_dir_all(root.join("var/lib/notifiarr")).unwrap();
        fs::create_dir_all(root.join("opt/unpackerr")).unwrap();
        fs::create_dir_all(root.join("etc")).unwrap();
        fs::write(root.join("etc/secret"), "do-not-leak\n").unwrap();
        fs::write(root.join("var/lib/notifiarr/.af-version"), "0.8.5\n").unwrap();
        fs::write(
            root.join("opt/unpackerr/.af-version"),
            "x".repeat(package_lifecycle::MAX_VERSION_RECEIPT_BYTES + 1),
        )
        .unwrap();

        // Leaf symlink at an allow-listed path
        fs::create_dir_all(root.join("var/lib/recyclarr")).unwrap();
        symlink(
            root.join("etc/secret"),
            root.join("var/lib/recyclarr/.af-version"),
        )
        .unwrap();

        // Symlink ancestor directory at an allow-listed path
        let real_dir = root.join("real-duplicati");
        fs::create_dir_all(&real_dir).unwrap();
        fs::write(real_dir.join(".af-version"), "2.1.0\n").unwrap();
        symlink(&real_dir, root.join("var/lib/duplicati")).unwrap();

        env::set_var("AETHERFLOW_FS_ROOT", &root);

        let sock_path = root.join("r.sock");
        let listener = tokio::net::UnixListener::bind(&sock_path).unwrap();
        env::set_var("AETHERFLOW_RUNNER_SOCK", &sock_path);

        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve_runner_connections(
            listener,
            build_runner_router(),
            async move {
                let _ = shutdown_rx.await;
            },
        ));

        // 1. Allow-listed valid regular receipt succeeds.
        let found =
            read_package_receipt_via_runner("notifiarr", Some("/var/lib/notifiarr/.af-version"))
                .await
                .unwrap();
        assert_eq!(found.as_deref(), Some("0.8.5\n"));

        // 2. Allow-listed absent receipt returns Ok(None) (not an error).
        let absent = read_package_receipt_via_runner(
            "notifiarr",
            Some("/var/lib/notifiarr/.af-components.json"),
        )
        .await
        .unwrap();
        assert_eq!(absent, None);

        // 3. Non-allow-listed paths are refused (arbitrary file, cross-package, traversal, filebot CLI).
        for disallowed in [
            "/etc/secret",
            "/etc/passwd",
            "/var/lib/duplicati/.af-version",
            "/var/lib/notifiarr/../duplicati/.af-version",
            "/var/lib/notifiarr/notifiarr.conf",
        ] {
            let err = read_package_receipt_via_runner("notifiarr", Some(disallowed))
                .await
                .unwrap_err();
            assert!(
                matches!(err, PackageReceiptRunnerError::Rejected(ref msg) if msg.contains("not allow-listed")),
                "expected not-allow-listed rejection for {disallowed}, got: {err:?}"
            );
        }
        let filebot_cli_err =
            read_package_receipt_via_runner("filebot", Some("/opt/filebot/.af-version"))
                .await
                .unwrap_err();
        assert!(
            matches!(filebot_cli_err, PackageReceiptRunnerError::Rejected(ref msg) if msg.contains("not allow-listed")),
            "filebot CLI receipt path must not be allow-listed: {filebot_cli_err:?}"
        );

        // 4. Leaf symlink receipt is rejected.
        let symlink_err =
            read_package_receipt_via_runner("recyclarr", Some("/var/lib/recyclarr/.af-version"))
                .await
                .unwrap_err();
        assert!(
            matches!(symlink_err, PackageReceiptRunnerError::Rejected(_)),
            "leaf symlink receipt must be rejected: {symlink_err:?}"
        );

        // 5. Symlink ancestor directory is rejected.
        let ancestor_err =
            read_package_receipt_via_runner("duplicati", Some("/var/lib/duplicati/.af-version"))
                .await
                .unwrap_err();
        assert!(
            matches!(ancestor_err, PackageReceiptRunnerError::Rejected(_)),
            "symlink ancestor dir must be rejected: {ancestor_err:?}"
        );

        // 6. Oversize receipt (> 64 KiB) is rejected.
        let oversize_err =
            read_package_receipt_via_runner("unpackerr", Some("/opt/unpackerr/.af-version"))
                .await
                .unwrap_err();
        assert!(
            matches!(oversize_err, PackageReceiptRunnerError::Rejected(ref msg) if msg.contains("exceeds")),
            "oversize receipt must be rejected: {oversize_err:?}"
        );

        // 7. Unknown package is rejected.
        let unknown_err = read_package_receipt_via_runner("unknown-pkg-xyz", None)
            .await
            .unwrap_err();
        assert!(
            matches!(unknown_err, PackageReceiptRunnerError::Rejected(_)),
            "unknown package must be rejected: {unknown_err:?}"
        );

        let _ = shutdown_tx.send(());
        let _ = server.await;
        for (k, prev) in saved_vars {
            match prev {
                Some(v) => env::set_var(k, v),
                None => env::remove_var(k),
            }
        }
        let _ = fs::remove_dir_all(&root);
    }
}
