use super::backend::run_direct;
use super::receipt_snapshots::{
    rollback_operation_state_with_runtime, snapshot_blueprint_targets,
    snapshot_candidate_receipts_with_env, FileSnapshot,
};
use super::redaction::sanitize_lifecycle_field;
use super::runtime_snapshot::PackageRuntimeSnapshot;
use af_models::{Package, PackageRunnerRequest};
use af_release::lifecycle;
use anyhow::{Context, Result};
use futures::StreamExt;
use once_cell::sync::Lazy;
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, SystemTime},
};
use tokio::sync::mpsc;

pub const JOB_MARKER: &str = "__RUNNER_JOB__:";
pub const RECEIPT_MARKER: &str = "__RUNNER_LIFECYCLE__:";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct LifecycleReceipt {
    pub job_id: String,
    pub package_id: String,
    pub action: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: String,
    pub app_port: i32,
}

pub fn package_service_units(package: &str) -> Result<Vec<String>> {
    let package = package_definition(package)?;
    let primary = if package.service_name.is_empty() {
        package.name.clone()
    } else {
        package.service_name
    };
    Ok(
        lifecycle::package_resources(&primary, &package.sandbox_service_ids)
            .into_iter()
            .collect(),
    )
}

/// The first non-empty of `AETHERFLOW_<NAME>` and its `AF_<NAME>` alias.
fn explicit_catalog_path(variable: &str) -> Option<PathBuf> {
    let alias = variable
        .strip_prefix("AETHERFLOW_")
        .map(|short| format!("AF_{short}"));
    [Some(variable.to_string()), alias]
        .into_iter()
        .flatten()
        .filter_map(|name| std::env::var(name).ok())
        .map(|path| path.trim().to_string())
        .find(|path| !path.is_empty())
        .map(PathBuf::from)
}

fn catalog_source(variable: &str, filename: &str, embedded: &str) -> Result<String> {
    if let Some(path) = explicit_catalog_path(variable) {
        return Ok(crate::open_and_read_regular_config(&path)?);
    }
    for path in crate::canonical_config_candidates(filename) {
        match crate::open_and_read_regular_config(&path) {
            Ok(s) => return Ok(s),
            Err(error) if crate::is_missing_config_candidate(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(embedded.into())
}

/// Minimum age of a config file's last change before its parse may be reused.
/// Kernel timestamps advance in ticks, so a rewrite inside the tick of the
/// previous one can leave every timestamp unchanged.
const CATALOG_SETTLE_AGE: Duration = Duration::from_millis(100);
/// Settle age for filesystems that only store whole-second timestamps.
const CATALOG_SETTLE_AGE_COARSE: Duration = Duration::from_secs(2);

/// `lstat` identity of one component of a config path.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PathIdentity {
    dev: u64,
    ino: u64,
    mode: u32,
    uid: u32,
    gid: u32,
    /// `(len, mtime, mtime_nsec, ctime, ctime_nsec)`, omitted for directories
    /// because sibling files change those.
    content: Option<(u64, i64, i64, i64, i64)>,
}

impl PathIdentity {
    /// Returns the `errno` when the component cannot be inspected, so a missing
    /// candidate that appears (or becomes unreadable) counts as a change.
    fn observe(path: &Path) -> Result<Self, Option<i32>> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path).map_err(|error| error.raw_os_error())?;
        Ok(Self {
            dev: meta.dev(),
            ino: meta.ino(),
            mode: meta.mode(),
            uid: meta.uid(),
            gid: meta.gid(),
            content: (!meta.is_dir()).then(|| {
                (
                    meta.len(),
                    meta.mtime(),
                    meta.mtime_nsec(),
                    meta.ctime(),
                    meta.ctime_nsec(),
                )
            }),
        })
    }

    fn is_settled(&self, now: SystemTime) -> bool {
        let Some((_, _, _, ctime, ctime_nsec)) = self.content else {
            return true;
        };
        let (Ok(secs), Ok(nanos)) = (u64::try_from(ctime), u32::try_from(ctime_nsec)) else {
            return false;
        };
        let required = if nanos == 0 {
            CATALOG_SETTLE_AGE_COARSE
        } else {
            CATALOG_SETTLE_AGE
        };
        now.duration_since(SystemTime::UNIX_EPOCH + Duration::new(secs, nanos))
            .is_ok_and(|age| age >= required)
    }
}

/// Everything the catalog load depends on: the config paths selected by the
/// environment, and the identity of each path and its ancestors.
struct CatalogFingerprint {
    sources: [Vec<PathBuf>; 2],
    identities: Vec<(PathBuf, Result<PathIdentity, Option<i32>>)>,
}

impl CatalogFingerprint {
    fn current_sources() -> [Vec<PathBuf>; 2] {
        [
            ("AETHERFLOW_PACKAGES_CONFIG", "packages.json"),
            (
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
            ),
        ]
        .map(
            |(variable, filename)| match explicit_catalog_path(variable) {
                Some(explicit) => vec![explicit],
                None => crate::canonical_config_candidates(filename),
            },
        )
    }

    fn observe() -> Self {
        let sources = Self::current_sources();
        let mut identities: Vec<(PathBuf, Result<PathIdentity, Option<i32>>)> = Vec::new();
        for source in sources.iter().flatten() {
            let mut components: Vec<&Path> = source
                .ancestors()
                .filter(|path| !path.as_os_str().is_empty())
                .collect();
            components.reverse();
            for component in components {
                let known = identities.iter().find(|(path, _)| path == component);
                let missing = match known {
                    Some((_, identity)) => identity.is_err(),
                    None => {
                        let identity = PathIdentity::observe(component);
                        let missing = identity.is_err();
                        identities.push((component.to_path_buf(), identity));
                        missing
                    }
                };
                if missing {
                    break;
                }
            }
        }
        Self {
            sources,
            identities,
        }
    }

    /// Re-reads the environment and every recorded `lstat`. A symlink swapped
    /// in for a config file or directory changes its identity, so the caller
    /// goes back to `open_and_read_regular_config`, which rejects it.
    fn is_current(&self) -> bool {
        self.sources == Self::current_sources()
            && self
                .identities
                .iter()
                .all(|(path, identity)| PathIdentity::observe(path) == *identity)
    }

    fn is_settled(&self, now: SystemTime) -> bool {
        self.identities
            .iter()
            .filter_map(|(_, identity)| identity.as_ref().ok())
            .all(|identity| identity.is_settled(now))
    }
}

struct CachedCatalog {
    fingerprint: CatalogFingerprint,
    packages: Vec<Package>,
    by_name: HashMap<String, usize>,
}

static CATALOG_CACHE: Lazy<RwLock<Option<Arc<CachedCatalog>>>> = Lazy::new(|| RwLock::new(None));

fn load_catalog(fingerprint: CatalogFingerprint) -> Result<CachedCatalog> {
    let mut packages: Vec<Package> = serde_json::from_str(&catalog_source(
        "AETHERFLOW_PACKAGES_CONFIG",
        "packages.json",
        crate::EMBEDDED_PACKAGES_JSON,
    )?)?;
    let automation: HashMap<String, af_models::PackageAutomation> =
        serde_json::from_str(&catalog_source(
            "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
            "package_automation.json",
            crate::EMBEDDED_AUTOMATION_JSON,
        )?)?;
    let mut names = std::collections::HashSet::new();
    let mut by_name = HashMap::with_capacity(packages.len());
    for (index, package) in packages.iter_mut().enumerate() {
        anyhow::ensure!(
            !package.name.trim().is_empty() && names.insert(package.name.to_ascii_lowercase()),
            "Package catalog has duplicate or empty identities"
        );
        by_name.insert(package.name.clone(), index);
        if let Some(automation) = automation.get(&package.name) {
            af_models::merge_package_automation(package, automation);
        }
    }
    Ok(CachedCatalog {
        fingerprint,
        packages,
        by_name,
    })
}

/// The validated catalog with automation merged, before any scoped update
/// channel. The parse is reused until an input in [`CatalogFingerprint`]
/// changes; failed loads are never cached.
fn shared_catalog() -> Result<Arc<CachedCatalog>> {
    let cached = CATALOG_CACHE.read().ok().and_then(|cache| cache.clone());
    if let Some(cached) = cached.filter(|cached| cached.fingerprint.is_current()) {
        return Ok(cached);
    }
    let observed_at = SystemTime::now();
    let loaded = Arc::new(load_catalog(CatalogFingerprint::observe())?);
    // Checking again after the read ties the parsed bytes to this fingerprint.
    if loaded.fingerprint.is_settled(observed_at) && loaded.fingerprint.is_current() {
        if let Ok(mut cache) = CATALOG_CACHE.write() {
            *cache = Some(Arc::clone(&loaded));
        }
    }
    Ok(loaded)
}

std::thread_local! {
    static SCOPED_PACKAGE_CHANNEL: std::cell::RefCell<Option<(String, String)>> =
        const { std::cell::RefCell::new(None) };
}

/// Scopes an update-channel overlay for `package_id` on the current thread so
/// `package_definition(package_id)` applies `af_models::apply_update_channel`
/// during post-install verification and runner version probes.
pub(crate) fn with_scoped_package_channel<R>(
    package_id: &str,
    channel: &str,
    f: impl FnOnce() -> R,
) -> R {
    struct ResetGuard(Option<(String, String)>);
    impl Drop for ResetGuard {
        fn drop(&mut self) {
            SCOPED_PACKAGE_CHANNEL.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let trimmed_pkg = package_id.trim();
    let trimmed_ch = channel.trim();
    let next = (!trimmed_pkg.is_empty() && !trimmed_ch.is_empty())
        .then(|| (trimmed_pkg.to_string(), trimmed_ch.to_string()));
    let prev = SCOPED_PACKAGE_CHANNEL.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), next));
    let _guard = ResetGuard(prev);
    f()
}

pub(super) fn package_definition(name: &str) -> Result<Package> {
    let catalog = shared_catalog()?;
    let mut package = catalog
        .by_name
        .get(name)
        .map(|&index| catalog.packages[index].clone())
        .context("Package catalog entry is unavailable")?;
    let scoped_channel = SCOPED_PACKAGE_CHANNEL.with(|cell| {
        cell.borrow()
            .as_ref()
            .filter(|(pkg, _)| pkg.eq_ignore_ascii_case(name))
            .map(|(_, ch)| ch.clone())
    });
    if let Some(channel) = scoped_channel {
        af_models::apply_update_channel(&mut package, &channel).map_err(anyhow::Error::msg)?;
    }
    Ok(package)
}

struct AdmittedLifecycleSnapshot {
    package_id: String,
    lifecycle_job_id: String,
    captured_at: std::time::Instant,
    fs_root: Option<PathBuf>,
    receipt_snapshots: Vec<FileSnapshot>,
    blueprint_snapshots: Vec<FileSnapshot>,
    vhost_backups: Vec<crate::VhostBackup>,
    runtime_snapshot: PackageRuntimeSnapshot,
}

static RUNNER_LIFECYCLE_SNAPSHOTS: once_cell::sync::Lazy<
    std::sync::Mutex<std::collections::HashMap<String, AdmittedLifecycleSnapshot>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

pub fn has_admitted_lifecycle_snapshot(package_id: &str, lifecycle_job_id: &str) -> bool {
    RUNNER_LIFECYCLE_SNAPSHOTS
        .lock()
        .ok()
        .and_then(|map| {
            map.get(package_id)
                .map(|snap| snap.lifecycle_job_id == lifecycle_job_id)
        })
        .unwrap_or(false)
}

#[cfg(test)]
pub fn admitted_lifecycle_snapshot_backup_root(
    package_id: &str,
    lifecycle_job_id: &str,
) -> Option<PathBuf> {
    RUNNER_LIFECYCLE_SNAPSHOTS.lock().ok().and_then(|map| {
        map.get(package_id)
            .filter(|snap| snap.lifecycle_job_id == lifecycle_job_id)
            .map(|snap| snap.runtime_snapshot.backup_root.clone())
    })
}

fn collect_stale_admitted_snapshots(database: &Path) -> Vec<AdmittedLifecycleSnapshot> {
    const MAX_SNAPSHOT_AGE: Duration = Duration::from_secs(2 * 3600);
    let candidate_keys: Vec<(String, String, bool)> = {
        let Ok(map) = RUNNER_LIFECYCLE_SNAPSHOTS.lock() else {
            return Vec::new();
        };
        map.values()
            .map(|s| {
                (
                    s.package_id.clone(),
                    s.lifecycle_job_id.clone(),
                    s.captured_at.elapsed() > MAX_SNAPSHOT_AGE,
                )
            })
            .collect()
    };
    if candidate_keys.is_empty() {
        return Vec::new();
    }
    let conn = af_release::fs_security::open_sqlite_isolated_readonly(database).ok();
    if let Some(ref c) = conn {
        let _ = c.busy_timeout(Duration::from_secs(2));
    }
    let mut to_evict: Vec<(String, String, bool)> = Vec::new();
    for (pkg, job_id, expired) in candidate_keys {
        let status: Option<String> = conn.as_ref().and_then(|c| {
            c.query_row(
                "SELECT status FROM package_lifecycle_jobs WHERE package_id=?1 AND job_id=?2",
                rusqlite::params![&pkg, &job_id],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten()
        });
        let still_active = matches!(
            status.as_deref(),
            Some("installing" | "updating" | "uninstalling")
        ) && !expired;
        if !still_active {
            let preserve = status.as_deref() == Some("interrupted");
            to_evict.push((pkg, job_id, preserve));
        }
    }
    if to_evict.is_empty() {
        return Vec::new();
    }
    let Ok(mut map) = RUNNER_LIFECYCLE_SNAPSHOTS.lock() else {
        return Vec::new();
    };
    let mut evicted = Vec::new();
    for (pkg, job_id, preserve) in to_evict {
        if map
            .get(&pkg)
            .is_some_and(|entry| entry.lifecycle_job_id == job_id)
        {
            if let Some(mut removed) = map.remove(&pkg) {
                if preserve {
                    removed.runtime_snapshot.preserve_on_drop = true;
                }
                evicted.push(removed);
            }
        }
    }
    evicted
}

pub async fn capture_admitted_lifecycle_snapshot(
    package_id: &str,
    lifecycle_job_id: &str,
    extra_units: &[String],
) -> Result<()> {
    let pkg_id = package_id.trim();
    let job_id = lifecycle_job_id.trim();
    anyhow::ensure!(
        !pkg_id.is_empty() && crate::SAFE_PKG_ID.is_match(pkg_id) && !pkg_id.contains(".."),
        "Invalid package identifier"
    );
    anyhow::ensure!(
        !job_id.is_empty(),
        "lifecycle_job_id is required for admitted snapshot capture"
    );
    let _pkg = package_definition(pkg_id)?;
    let env_cfg = crate::PackageExecutionEnv::default();
    let (guard, database) =
        crate::acquire_owned_lifecycle_snapshot_guard(env_cfg.fs_root.as_deref(), pkg_id, job_id)
            .await?;

    if has_admitted_lifecycle_snapshot(pkg_id, job_id) {
        drop(guard);
        return Ok(());
    }

    let mut units: Vec<String> = package_service_units(pkg_id)?
        .into_iter()
        .filter(|u| !u.starts_with("port:"))
        .collect();
    for u in extra_units {
        let trimmed = u.trim();
        if !trimmed.is_empty()
            && !trimmed.starts_with("port:")
            && crate::SAFE_SERVICE_NAME.is_match(trimmed)
            && !units.iter().any(|existing| existing == trimmed)
        {
            units.push(trimmed.to_string());
        }
    }

    let pkg_owned = pkg_id.to_string();
    let job_owned = job_id.to_string();
    let captured = tokio::task::spawn_blocking(move || -> Result<AdmittedLifecycleSnapshot> {
        let stale = collect_stale_admitted_snapshots(&database);
        drop(stale);
        let receipt_snapshots = snapshot_candidate_receipts_with_env(&pkg_owned, &env_cfg)
            .map_err(anyhow::Error::msg)?;
        let blueprint_snapshots =
            snapshot_blueprint_targets(&pkg_owned, &env_cfg).map_err(anyhow::Error::msg)?;
        let vhost_backups =
            crate::snapshot_app_vhost_backups(&pkg_owned, env_cfg.fs_root.as_deref())?;
        let runtime_snapshot = PackageRuntimeSnapshot::capture(&pkg_owned, &units, &env_cfg, false)
            .map_err(anyhow::Error::msg)?;
        Ok(AdmittedLifecycleSnapshot {
            package_id: pkg_owned,
            lifecycle_job_id: job_owned,
            captured_at: std::time::Instant::now(),
            fs_root: env_cfg.fs_root.clone(),
            receipt_snapshots,
            blueprint_snapshots,
            vhost_backups,
            runtime_snapshot,
        })
    })
    .await
    .context("Runner lifecycle snapshot capture worker failed")??;

    let replaced = {
        let mut map = RUNNER_LIFECYCLE_SNAPSHOTS
            .lock()
            .map_err(|_| anyhow::anyhow!("Runner lifecycle snapshot registry poisoned"))?;
        map.insert(pkg_id.to_string(), captured)
    };
    if let Some(old) = replaced {
        let _ = tokio::task::spawn_blocking(move || drop(old)).await;
    }
    drop(guard);
    Ok(())
}

pub async fn restore_admitted_lifecycle_snapshot(
    package_id: &str,
    lifecycle_job_id: &str,
) -> Result<()> {
    let pkg_id = package_id.trim();
    let job_id = lifecycle_job_id.trim();
    anyhow::ensure!(
        !pkg_id.is_empty() && crate::SAFE_PKG_ID.is_match(pkg_id) && !pkg_id.contains(".."),
        "Invalid package identifier"
    );
    anyhow::ensure!(
        !job_id.is_empty(),
        "lifecycle_job_id is required for admitted snapshot restoration"
    );
    let env_cfg = crate::PackageExecutionEnv::default();
    let (guard, _database) =
        crate::acquire_owned_lifecycle_snapshot_guard(env_cfg.fs_root.as_deref(), pkg_id, job_id)
            .await?;

    let snapshot = {
        let mut map = RUNNER_LIFECYCLE_SNAPSHOTS
            .lock()
            .map_err(|_| anyhow::anyhow!("Runner lifecycle snapshot registry poisoned"))?;
        match map.get(pkg_id) {
            Some(entry) if entry.lifecycle_job_id == job_id => map.remove(pkg_id),
            _ => None,
        }
    };
    let Some(entry) = snapshot else {
        drop(guard);
        anyhow::bail!(
            "No active runtime snapshot registered for package '{}' and job '{}'",
            pkg_id,
            job_id
        );
    };

    let (restore_res, fs_root, vhosts_changed) = tokio::task::spawn_blocking(move || {
        let AdmittedLifecycleSnapshot {
            fs_root,
            receipt_snapshots,
            blueprint_snapshots,
            vhost_backups,
            mut runtime_snapshot,
            ..
        } = entry;
        let mut vhosts_reverted = false;
        let res = (|| -> Result<(), String> {
            // Restore vhost backups before runtime and blueprint snapshots because
            // PackageRuntimeSnapshot::capture also snapshots Apache vhosts; running
            // restore_app_vhost_backups first detects drift for Apache reload.
            vhosts_reverted =
                crate::restore_app_vhost_backups(&vhost_backups).map_err(|e| e.to_string())?;
            rollback_operation_state_with_runtime(
                &receipt_snapshots,
                &blueprint_snapshots,
                Some(&mut runtime_snapshot),
            )?;
            Ok(())
        })();
        let res = match res {
            Ok(()) => Ok(()),
            Err(err) => {
                runtime_snapshot.preserve_on_drop = true;
                let preserved = runtime_snapshot.backup_root.display().to_string();
                Err(format!("{err}; recovery backup preserved at {preserved}"))
            }
        };
        drop(runtime_snapshot);
        (res, fs_root, vhosts_reverted)
    })
    .await
    .context("Runner lifecycle snapshot restore worker failed")?;

    if restore_res.is_ok()
        && fs_root.is_none()
        && std::env::var_os("AETHERFLOW_SYSTEMD_ROOT").is_none()
    {
        let systemctl_bin = std::env::var("AETHERFLOW_SYSTEMCTL_BIN")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "systemctl".to_string());
        let mut cmd = tokio::process::Command::new(systemctl_bin);
        cmd.arg("daemon-reload");
        let _ = crate::bounded_command::output(cmd, Duration::from_secs(15), 64 * 1024).await;
    }
    if vhosts_changed {
        crate::reload_apache_after_rollback_if_live(fs_root.as_deref()).await;
    }
    drop(guard);
    restore_res.map_err(anyhow::Error::msg)
}

pub async fn discard_admitted_lifecycle_snapshot(
    package_id: &str,
    lifecycle_job_id: &str,
    preserve_backup: bool,
) -> Result<bool> {
    let pkg_id = package_id.trim();
    let job_id = lifecycle_job_id.trim();
    anyhow::ensure!(
        !pkg_id.is_empty() && crate::SAFE_PKG_ID.is_match(pkg_id) && !pkg_id.contains(".."),
        "Invalid package identifier"
    );
    anyhow::ensure!(
        !job_id.is_empty(),
        "lifecycle_job_id is required for admitted snapshot discard"
    );
    let removed = {
        let mut map = RUNNER_LIFECYCLE_SNAPSHOTS
            .lock()
            .map_err(|_| anyhow::anyhow!("Runner lifecycle snapshot registry poisoned"))?;
        match map.get(pkg_id) {
            Some(entry) if entry.lifecycle_job_id == job_id => map.remove(pkg_id),
            _ => None,
        }
    };
    let Some(mut entry) = removed else {
        return Ok(false);
    };
    if preserve_backup {
        entry.runtime_snapshot.preserve_on_drop = true;
    }
    tokio::task::spawn_blocking(move || drop(entry))
        .await
        .context("Runner lifecycle snapshot discard worker failed")?;
    Ok(true)
}

pub fn execute_coordinated_package_stream(
    request: PackageRunnerRequest,
) -> impl futures::Stream<Item = std::io::Result<String>> + Send {
    async_stream::stream! {
        if !request.lifecycle_job_id.is_empty() {
            if matches!(request.action.as_str(), "install" | "reinstall" | "update")
                && !has_admitted_lifecycle_snapshot(&request.package_id, &request.lifecycle_job_id)
            {
                if let Err(error) = capture_admitted_lifecycle_snapshot(
                    &request.package_id,
                    &request.lifecycle_job_id,
                    &[],
                )
                .await
                {
                    let sanitized = sanitize_lifecycle_field(&error.to_string());
                    yield Ok(format!("__RUNNER_EXIT_ERROR__:{sanitized}\n"));
                    return;
                }
            }
            let stream = crate::execute_package_request_stream(request);
            tokio::pin!(stream);
            while let Some(line) = stream.next().await { yield line; }
            return;
        }
        let mut receiver = spawn_worker(request, |request, sender| async move {
            run_direct(request, &sender).await
        });
        while let Some(line) = receiver.recv().await { yield Ok(line); }
    }
}

pub(super) fn spawn_worker<Run, RunFuture>(
    request: PackageRunnerRequest,
    run: Run,
) -> mpsc::Receiver<String>
where
    Run: FnOnce(PackageRunnerRequest, mpsc::Sender<String>) -> RunFuture + Send + 'static,
    RunFuture: std::future::Future<Output = Result<LifecycleReceipt>> + Send + 'static,
{
    let (sender, receiver) = mpsc::channel(128);
    tokio::spawn(async move {
        let result = run(request, sender.clone()).await;
        match result {
            Ok(receipt) => match serde_json::to_string(&receipt) {
                Ok(json) => {
                    let _ = sender.send(format!("{RECEIPT_MARKER}{json}\n")).await;
                }
                Err(_) => {
                    let _ = sender
                        .send(
                            "__RUNNER_EXIT_ERROR__:Lifecycle receipt serialization failed\n".into(),
                        )
                        .await;
                }
            },
            Err(error) => {
                tracing::error!(error = %error, "Direct package lifecycle could not confirm completion");
                let sanitized_err = sanitize_lifecycle_field(&error.to_string());
                let _ = sender
                    .send(format!(
                        "__RUNNER_EXIT_ERROR__:Lifecycle completion could not be confirmed: {}; inspect durable package status before retrying\n",
                        sanitized_err
                    ))
                    .await;
            }
        }
    });
    receiver
}

#[cfg(all(test, unix))]
mod catalog_cache_tests {
    use super::*;
    use std::{env, fs, os::unix::fs::symlink};

    /// Reruns the named test alone in a child process, because it changes the
    /// environment and the process-wide catalog cache.
    fn isolated(test: &str) -> bool {
        let name = format!("package_lifecycle::admitted_snapshots::catalog_cache_tests::{test}");
        if env::var("AF_CATALOG_CACHE_CHILD").as_deref() == Ok(&name) {
            return true;
        }
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", &name, "--include-ignored", "--nocapture"])
            .env("AF_CATALOG_CACHE_CHILD", &name)
            .status()
            .unwrap()
            .success());
        false
    }

    struct Fixture {
        root: PathBuf,
        packages: PathBuf,
        automation: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let root = env::temp_dir().join(format!("af-catalog-cache-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(root.join("config")).unwrap();
            let packages = root.join("config/packages.json");
            let automation = root.join("config/automation.json");
            for alias in ["AF_PACKAGES_CONFIG", "AF_PACKAGE_AUTOMATION_CONFIG"] {
                env::remove_var(alias);
            }
            env::set_var("AETHERFLOW_PACKAGES_CONFIG", &packages);
            env::set_var("AETHERFLOW_PACKAGE_AUTOMATION_CONFIG", &automation);
            write_catalog(&packages, "alpha");
            fs::write(
                &automation,
                r#"{"demo":{"update_source":"apt","update_package":"demo-one"}}"#,
            )
            .unwrap();
            let fixture = Self {
                root,
                packages,
                automation,
            };
            fixture.warm();
            fixture
        }

        /// Waits out the settle age and proves the cache is in use.
        fn warm(&self) {
            std::thread::sleep(CATALOG_SETTLE_AGE * 2);
            let first = shared_catalog().unwrap();
            assert!(Arc::ptr_eq(&first, &shared_catalog().unwrap()));
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn write_catalog(path: &Path, label: &str) {
        fs::write(
            path,
            format!(
                r#"[{{"name":"demo","label":"{label}","description":"d","lock_file":"/install/.demo.lock","category":"test"}}]"#
            ),
        )
        .unwrap();
    }

    fn label() -> String {
        package_definition("demo").unwrap().label
    }

    #[test]
    fn unchanged_catalog_is_parsed_once_and_channels_stay_out_of_it() {
        if !isolated("unchanged_catalog_is_parsed_once_and_channels_stay_out_of_it") {
            return;
        }
        let _fixture = Fixture::new();
        let before = shared_catalog().unwrap();
        let package = package_definition("demo").unwrap();
        assert_eq!(package.label, "alpha");
        assert_eq!(package.update_package, "demo-one");
        with_scoped_package_channel("demo", "nightly", || {
            let _ = package_definition("demo");
        });
        assert!(package_definition("demo")
            .unwrap()
            .active_channel_spec
            .is_none());
        assert!(package_definition("absent").is_err());
        assert!(Arc::ptr_eq(&before, &shared_catalog().unwrap()));
    }

    #[test]
    fn every_kind_of_content_change_is_seen_on_the_next_read() {
        if !isolated("every_kind_of_content_change_is_seen_on_the_next_read") {
            return;
        }
        let fixture = Fixture::new();

        // Same length, and the previous modification time put back.
        let modified = fs::metadata(&fixture.packages).unwrap().modified().unwrap();
        write_catalog(&fixture.packages, "bravo");
        fs::File::options()
            .write(true)
            .open(&fixture.packages)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(label(), "bravo");

        fixture.warm();
        let staged = fixture.root.join("config/staged.json");
        write_catalog(&staged, "delta");
        fs::rename(&staged, &fixture.packages).unwrap();
        assert_eq!(label(), "delta");

        fixture.warm();
        fs::write(
            &fixture.automation,
            r#"{"demo":{"update_source":"apt","update_package":"demo-two"}}"#,
        )
        .unwrap();
        assert_eq!(
            package_definition("demo").unwrap().update_package,
            "demo-two"
        );

        fixture.warm();
        fs::write(&fixture.packages, "{corrupt").unwrap();
        assert!(package_definition("demo").is_err());
        fs::remove_file(&fixture.packages).unwrap();
        assert!(package_definition("demo").is_err());
        write_catalog(&fixture.packages, "hotel");
        assert_eq!(label(), "hotel");

        // Rewrites faster than the clock tick: none may be missed.
        for round in 0..200 {
            let expected = format!("round-{round:03}");
            write_catalog(&fixture.packages, &expected);
            assert_eq!(label(), expected);
        }
    }

    #[test]
    fn switching_the_configured_path_or_its_alias_switches_the_catalog() {
        if !isolated("switching_the_configured_path_or_its_alias_switches_the_catalog") {
            return;
        }
        let fixture = Fixture::new();
        let other = fixture.root.join("config/other.json");
        write_catalog(&other, "other");
        env::set_var("AETHERFLOW_PACKAGES_CONFIG", &other);
        assert_eq!(label(), "other");
        env::set_var("AETHERFLOW_PACKAGES_CONFIG", &fixture.packages);
        assert_eq!(label(), "alpha");
        env::remove_var("AETHERFLOW_PACKAGES_CONFIG");
        env::set_var("AF_PACKAGES_CONFIG", &other);
        assert_eq!(label(), "other");
        env::set_var("AF_PACKAGES_CONFIG", fixture.root.join("missing.json"));
        assert!(package_definition("demo").is_err());
    }

    #[test]
    fn a_symlink_swapped_in_after_caching_is_rejected() {
        if !isolated("a_symlink_swapped_in_after_caching_is_rejected") {
            return;
        }
        let fixture = Fixture::new();
        let real = fixture.root.join("config/real.json");
        fs::rename(&fixture.packages, &real).unwrap();
        symlink(&real, &fixture.packages).unwrap();
        assert!(package_definition("demo").is_err());

        fs::remove_file(&fixture.packages).unwrap();
        fs::rename(&real, &fixture.packages).unwrap();
        assert_eq!(label(), "alpha");
        fixture.warm();
        let moved = fixture.root.join("moved");
        fs::rename(fixture.root.join("config"), &moved).unwrap();
        symlink(&moved, fixture.root.join("config")).unwrap();
        assert!(package_definition("demo").is_err());
    }

    #[test]
    fn recently_changed_files_are_not_settled() {
        let ctime = 1_700_000_000;
        let identity = |ctime_nsec| PathIdentity {
            dev: 1,
            ino: 1,
            mode: 0o100_644,
            uid: 0,
            gid: 0,
            content: Some((1, ctime, ctime_nsec, ctime, ctime_nsec)),
        };
        let at = |millis| {
            SystemTime::UNIX_EPOCH
                + Duration::from_secs(ctime as u64)
                + Duration::from_millis(millis)
        };
        assert!(!identity(1).is_settled(at(50)));
        assert!(identity(1).is_settled(at(150)));
        assert!(!identity(0).is_settled(at(150)), "whole-second timestamps");
        assert!(identity(0).is_settled(at(2_000)));
        let mut future = identity(1);
        future.content = Some((1, 0, 0, ctime + 60, 1));
        assert!(!future.is_settled(at(0)));
    }

    /// The lookup as it was before the cache: read, parse and validate both
    /// files on every call.
    fn package_definition_uncached(name: &str) -> Result<Package> {
        let packages: Vec<Package> = serde_json::from_str(&catalog_source(
            "AETHERFLOW_PACKAGES_CONFIG",
            "packages.json",
            crate::EMBEDDED_PACKAGES_JSON,
        )?)?;
        let automation: HashMap<String, af_models::PackageAutomation> =
            serde_json::from_str(&catalog_source(
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
                crate::EMBEDDED_AUTOMATION_JSON,
            )?)?;
        let mut names = std::collections::HashSet::new();
        for package in &packages {
            anyhow::ensure!(
                !package.name.trim().is_empty() && names.insert(package.name.to_ascii_lowercase()),
                "Package catalog has duplicate or empty identities"
            );
        }
        let mut package = packages
            .into_iter()
            .find(|package| package.name == name)
            .context("Package catalog entry is unavailable")?;
        if let Some(automation) = automation.get(name) {
            af_models::merge_package_automation(&mut package, automation);
        }
        Ok(package)
    }

    #[test]
    #[ignore = "benchmark"]
    fn bench_2b_runner_package_definition() {
        if !isolated("bench_2b_runner_package_definition") {
            return;
        }
        let config = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../config");
        for (variable, file) in [
            ("AETHERFLOW_PACKAGES_CONFIG", "packages.json"),
            (
                "AETHERFLOW_PACKAGE_AUTOMATION_CONFIG",
                "package_automation.json",
            ),
        ] {
            env::set_var(variable, config.join(file).canonicalize().unwrap());
        }
        assert_eq!(
            serde_json::to_value(package_definition_uncached("jellyfin").unwrap()).unwrap(),
            serde_json::to_value(package_definition("jellyfin").unwrap()).unwrap(),
        );
        let time = |lookup: fn(&str) -> Result<Package>| {
            let started = std::time::Instant::now();
            for _ in 0..100 {
                std::hint::black_box(lookup("jellyfin").unwrap());
            }
            started.elapsed()
        };
        let before = time(package_definition_uncached);
        let after = time(package_definition);
        println!(
            "bench_2b package_definition(\"jellyfin\") x100: BEFORE {before:?} AFTER {after:?} ratio {:.1}x",
            before.as_secs_f64() / after.as_secs_f64()
        );
    }
}
