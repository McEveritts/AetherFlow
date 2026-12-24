use super::*;

/// Helper recognizing 7..=40 character lowercase/uppercase hexadecimal strings (`^[0-9a-fA-F]{7,40}$`)
/// that contain NO dots (`.`), and either are 40 chars OR contain at least one hex letter `[a-fA-F]`.
pub fn is_git_commit_sha(token: &str) -> bool {
    af_release::lifecycle::is_hex_commit(token.trim())
}

/// Normalizes a version token or tag into a canonical version string.
pub fn normalize_version_token(raw: &str) -> String {
    let extracted = extract_version(raw, "");
    if !extracted.is_empty() {
        extracted
    } else {
        raw.trim()
            .strip_prefix('v')
            .or_else(|| raw.trim().strip_prefix('V'))
            .unwrap_or(raw.trim())
            .to_string()
    }
}

/// Parses a synthetic commit-suffixed version such as `0.1.0-6e840ac`.
pub fn parse_synthetic_commit_version(token: &str) -> Option<(&str, &str)> {
    let s = token
        .trim()
        .strip_prefix('v')
        .or_else(|| token.trim().strip_prefix('V'))
        .unwrap_or(token.trim());
    let (prefix, sha) = s.rsplit_once('-')?;
    if sha.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if !is_git_commit_sha(sha) {
        return None;
    }
    if prefix
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        Some((prefix, sha))
    } else {
        None
    }
}

/// Parses a multi-component manifest like `frontend:<sha>,backend:<sha>,proxy:<sha>` or generic `comp1:1.1,comp2:2.0`.
pub fn parse_component_manifest(token: &str) -> Option<HashMap<String, String>> {
    let s = token.trim();
    if !s.contains(':') && !s.contains('=') {
        return None;
    }
    let parts: Vec<&str> = s.split(',').collect();
    let mut seen = std::collections::HashSet::new();
    for p in &parts {
        let trimmed = p.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (k, _) = {
            let idx = trimmed.find(['=', ':'])?;
            (&trimmed[..idx], &trimmed[idx + 1..])
        };
        let key = k.trim().to_lowercase();
        if key.is_empty() || !seen.insert(key) {
            return None;
        }
    }
    af_release::lifecycle::parse_component_manifest(s)
}

pub fn normalize_component_manifest(map: &HashMap<String, String>) -> String {
    if map.contains_key("frontend")
        && map.contains_key("backend")
        && map.contains_key("proxy")
        && map.len() == 3
    {
        format!(
            "frontend:{},backend:{},proxy:{}",
            map["frontend"], map["backend"], map["proxy"]
        )
    } else {
        let mut keys: Vec<_> = map.keys().collect();
        keys.sort();
        keys.iter()
            .map(|k| format!("{}:{}", k, map[*k]))
            .collect::<Vec<_>>()
            .join(",")
    }
}

pub fn is_component_manifest(token: &str) -> bool {
    parse_component_manifest(token).is_some()
}

/// Status text is public (Marketplace) and visible to ordinary Services viewers.
/// Only fixed summaries may cross this boundary, including historical DB/cache rows.
pub fn public_update_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("rate limit") {
        return "GitHub API rate limit reached; retaining last confirmed version".to_string();
    }
    match error {
        "" => String::new(),
        "Installed version could not be confirmed"
        | "Latest version could not be confirmed"
        | "Installed version could not be confirmed; Latest version could not be confirmed"
        | "Installed version probe returned no output; retaining last known installed version"
        | "GitHub API rate limit reached; retaining last confirmed version" => error.to_string(),
        _ => "Update status could not be confirmed".to_string(),
    }
}

/// Sanitizes internal update check error messages into stable, safe descriptions.
pub fn sanitize_update_check_error(error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    if lower.contains("rate limit") {
        "GitHub API rate limit reached; retaining last confirmed version".to_string()
    } else {
        public_update_error(error)
    }
}

pub(in crate::workers) fn serialize_update_error<S: serde::Serializer>(
    error: &str,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&public_update_error(error))
}

pub fn ensure_app_updates_columns() {
    let Ok(conn) = af_db::get_conn() else {
        return;
    };
    ensure_app_updates_columns_with_connection(&conn);
}

pub fn ensure_app_updates_columns_with_connection(conn: &rusqlite::Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS app_updates (
            package_name TEXT PRIMARY KEY,
            installed_version TEXT,
            latest_version TEXT,
            update_available BOOLEAN,
            update_url TEXT,
            checked_at DATETIME,
            last_error TEXT,
            source_key TEXT NOT NULL DEFAULT ''
        );
        ALTER TABLE app_updates ADD COLUMN source_key TEXT NOT NULL DEFAULT '';",
    );
}

pub(in crate::workers) static PACKAGE_UPDATE_CACHE_DB_PATH: Lazy<Mutex<String>> =
    Lazy::new(|| Mutex::new(String::new()));

pub(in crate::workers) static PACKAGE_UPDATE_CACHE_EPOCH: Lazy<Mutex<String>> =
    Lazy::new(|| Mutex::new(String::new()));

fn read_package_lifecycle_epoch_on_conn(conn: &rusqlite::Connection) -> String {
    conn.query_row(
        "SELECT value FROM system_config WHERE key = 'package_lifecycle_epoch' LIMIT 1",
        [],
        |r| r.get::<_, String>(0),
    )
    .unwrap_or_default()
}

fn read_package_lifecycle_epoch() -> String {
    let Ok(conn) = af_db::get_read_conn() else {
        return String::new();
    };
    read_package_lifecycle_epoch_on_conn(&conn)
}

pub(in crate::workers) fn capture_package_lifecycle_snapshot() -> (String, String) {
    let db_path = af_db::get_db_path();
    let epoch = read_package_lifecycle_epoch();
    (db_path, epoch)
}

fn parse_package_lifecycle_epoch(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        Some(0)
    } else {
        trimmed.parse::<u64>().ok()
    }
}

fn package_lifecycle_epoch_matches(live_epoch: &str, probe_epoch: &str) -> bool {
    match (
        parse_package_lifecycle_epoch(live_epoch),
        parse_package_lifecycle_epoch(probe_epoch),
    ) {
        (Some(live_num), Some(probe_num)) => live_num == probe_num,
        _ => live_epoch.trim() == probe_epoch.trim(),
    }
}

/// Synchronizes `PACKAGE_UPDATE_CACHE` against a `(db_path, snapshot_epoch)`
/// pair captured outside the cache mutex.
///
/// Returns `true` when the snapshot is current (or advanced the cache to a
/// newer DB/epoch) and may populate the cache, or `false` when the cache has
/// already advanced past `snapshot_epoch` for the same DB (caller must skip
/// repopulating the cache from the stale snapshot).
fn sync_package_update_cache_generation(
    cache: &mut HashMap<String, PackageUpdateRecord>,
    db_path: &str,
    snapshot_epoch: &str,
) -> bool {
    let mut db_changed = false;
    if let Ok(mut tracked_db) = PACKAGE_UPDATE_CACHE_DB_PATH.lock() {
        if tracked_db.as_str() != db_path {
            db_changed = true;
            *tracked_db = db_path.to_string();
        }
    }

    if let Ok(mut tracked_epoch) = PACKAGE_UPDATE_CACHE_EPOCH.lock() {
        if db_changed {
            *tracked_epoch = snapshot_epoch.to_string();
            cache.clear();
            return true;
        }
        if tracked_epoch.as_str() == snapshot_epoch {
            return true;
        }
        if let (Some(tracked_num), Some(snapshot_num)) = (
            parse_package_lifecycle_epoch(&tracked_epoch),
            parse_package_lifecycle_epoch(snapshot_epoch),
        ) {
            if snapshot_num == tracked_num {
                return true;
            }
            if snapshot_num < tracked_num {
                return false;
            }
        }
        *tracked_epoch = snapshot_epoch.to_string();
        cache.clear();
        return true;
    }

    if db_changed {
        cache.clear();
    }
    true
}

fn load_previous_package_update_snapshot() -> (String, String, HashMap<String, PackageUpdateRecord>)
{
    let db_path = af_db::get_db_path();
    let mut snapshot_epoch = String::new();
    let mut result = HashMap::new();

    if let Ok(conn) = af_db::get_read_conn() {
        let in_tx = conn.execute_batch("BEGIN DEFERRED").is_ok();
        snapshot_epoch = read_package_lifecycle_epoch_on_conn(&conn);

        let with_source_sql =
            "SELECT package_name, COALESCE(installed_version, ''), COALESCE(latest_version, ''),
                    COALESCE(update_available, 0), COALESCE(update_url, ''),
                    COALESCE(CAST(checked_at AS TEXT), ''), COALESCE(last_error, ''),
                    COALESCE(source_key, '')
             FROM app_updates";
        let fallback_sql =
            "SELECT package_name, COALESCE(installed_version, ''), COALESCE(latest_version, ''),
                    COALESCE(update_available, 0), COALESCE(update_url, ''),
                    COALESCE(CAST(checked_at AS TEXT), ''), COALESCE(last_error, ''),
                    ''
             FROM app_updates";

        let stmt_res = conn
            .prepare(with_source_sql)
            .or_else(|_| conn.prepare(fallback_sql));
        if let Ok(mut stmt) = stmt_res {
            if let Ok(rows) = stmt.query_map([], |r| {
                let pkg_id: String = r.get(0)?;
                let installed_ver: String = r.get(1)?;
                Ok(PackageUpdateRecord {
                    package_id: pkg_id,
                    installed: !installed_ver.is_empty(),
                    installed_version: installed_ver,
                    latest_version: r.get(2)?,
                    update_available: r.get(3)?,
                    release_url: r.get(4)?,
                    checked_at: r.get(5)?,
                    error: public_update_error(&r.get::<_, String>(6)?),
                    source_key: r.get(7)?,
                })
            }) {
                for row in rows.flatten() {
                    result.insert(row.package_id.clone(), row);
                }
            }
        }
        if in_tx {
            let _ = conn.execute_batch("COMMIT");
        }
    }
    (db_path, snapshot_epoch, result)
}

pub fn load_previous_package_update_records() -> HashMap<String, PackageUpdateRecord> {
    load_previous_package_update_snapshot().2
}

fn apply_package_update_snapshot_to_cache(
    cache: &mut HashMap<String, PackageUpdateRecord>,
    db_path: &str,
    snapshot_epoch: &str,
    result: &mut HashMap<String, PackageUpdateRecord>,
) {
    if !sync_package_update_cache_generation(cache, db_path, snapshot_epoch) {
        *result = cache.clone();
        return;
    }
    for (k, v) in result.iter() {
        cache.entry(k.clone()).or_insert_with(|| v.clone());
    }
    for (k, v) in cache.iter() {
        let should_overlay = match result.get(k) {
            None => true,
            Some(db_rec) => !v.checked_at.is_empty() && v.checked_at > db_rec.checked_at,
        };
        if should_overlay {
            result.insert(k.clone(), v.clone());
        }
    }
}

/// Returns persisted and cached update records with safe status summaries.
pub fn get_package_update_map() -> HashMap<String, PackageUpdateRecord> {
    let (db_path, snapshot_epoch, mut result) = load_previous_package_update_snapshot();

    if let Ok(mut cache) = PACKAGE_UPDATE_CACHE.lock() {
        apply_package_update_snapshot_to_cache(&mut cache, &db_path, &snapshot_epoch, &mut result);
    }

    for record in result.values_mut() {
        record.error = public_update_error(&record.error);
    }
    result
}

fn should_track_package_with_discovery(pkg: &Package, discovery_pkg: &Package) -> bool {
    if should_track_package(pkg) || should_track_package(discovery_pkg) {
        return true;
    }
    matches!(
        discovery_pkg.update_source.as_str(),
        "apt_remote" | "grafana" | "npm" | "oci" | "gitea_nightly" | "kasmvnc_preview"
    )
}

fn ensure_system_config_table(conn: &rusqlite::Connection) {
    let _ = conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS system_config (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL,
            updated_at DATETIME DEFAULT CURRENT_TIMESTAMP
        );",
    );
}

fn invalidate_app_updates_and_bump_epoch_in_tx(
    conn: &rusqlite::Connection,
    clean: &str,
) -> rusqlite::Result<String> {
    let lock_alias = af_models::resolve_package_lock_name(clean);
    conn.execute(
        "UPDATE app_updates
         SET source_key = '',
             latest_version = '',
             update_available = 0,
             update_url = '',
             last_error = ''
         WHERE LOWER(package_name) IN (LOWER(?1), LOWER(?2))",
        params![clean, lock_alias],
    )?;
    let next_epoch = read_package_lifecycle_epoch_on_conn(conn)
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        .saturating_add(1)
        .to_string();
    conn.execute(
        "INSERT INTO system_config (key, value, updated_at)
         VALUES ('package_lifecycle_epoch', ?1, CURRENT_TIMESTAMP)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = CURRENT_TIMESTAMP",
        params![next_epoch],
    )?;
    Ok(next_epoch)
}

/// Invalidates a package's cached and persisted `app_updates` entry after an
/// update-channel change (emptying `source_key` and `latest_version`), and
/// bumps `package_lifecycle_epoch` so any in-flight probe from the previous
/// channel cannot write stale results back.
pub fn invalidate_package_update_for_channel_change(pkg_name: &str) {
    let clean = pkg_name.trim();
    if clean.is_empty() {
        return;
    }
    let db_path = af_db::get_db_path();
    let mut bumped_epoch = None;
    if let Ok(conn) = af_db::get_conn() {
        ensure_app_updates_columns_with_connection(&conn);
        ensure_system_config_table(&conn);
        if conn.execute_batch("BEGIN IMMEDIATE").is_ok() {
            match invalidate_app_updates_and_bump_epoch_in_tx(&conn, clean) {
                Ok(next_epoch) => {
                    if conn.execute_batch("COMMIT").is_ok() {
                        bumped_epoch = Some(next_epoch);
                    } else {
                        let _ = conn.execute_batch("ROLLBACK");
                    }
                }
                Err(_) => {
                    let _ = conn.execute_batch("ROLLBACK");
                }
            }
        }
    }
    let lock_alias = af_models::resolve_package_lock_name(clean);
    if let Ok(mut cache) = PACKAGE_UPDATE_CACHE.lock() {
        if let Some(ref epoch) = bumped_epoch {
            let _ = sync_package_update_cache_generation(&mut cache, &db_path, epoch);
        }
        cache.retain(|k, _| !k.eq_ignore_ascii_case(clean) && !k.eq_ignore_ascii_case(lock_alias));
    }
}

/// Atomically updates `package_update_channels.selected_channel`, invalidates
/// `app_updates` for `pkg_name`, and bumps `package_lifecycle_epoch` inside a
/// single `BEGIN IMMEDIATE` transaction on `conn`.
pub fn set_selected_package_channel_and_invalidate_with_conn(
    conn: &rusqlite::Connection,
    pkg_name: &str,
    channel: &str,
    updated_by: &str,
) -> anyhow::Result<(af_db::PackageUpdateChannelRow, String)> {
    let clean = pkg_name.trim();
    anyhow::ensure!(!clean.is_empty(), "package_name must not be empty");
    ensure_app_updates_columns_with_connection(conn);
    ensure_system_config_table(conn);
    af_db::ensure_package_update_channels_schema(conn)?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let tx_res = (|| -> anyhow::Result<(af_db::PackageUpdateChannelRow, String)> {
        let row = af_db::set_selected_package_channel_with_conn(conn, clean, channel, updated_by)?;
        let next_epoch = invalidate_app_updates_and_bump_epoch_in_tx(conn, clean)?;
        conn.execute_batch("COMMIT")?;
        Ok((row, next_epoch))
    })();
    if tx_res.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    tx_res
}

/// Atomically persists the selected update channel, invalidates `app_updates`,
/// bumps `package_lifecycle_epoch`, and evicts the in-memory update cache entry.
pub fn set_selected_package_channel_and_invalidate(
    pkg_name: &str,
    channel: &str,
    updated_by: &str,
) -> anyhow::Result<af_db::PackageUpdateChannelRow> {
    let clean = pkg_name.trim();
    anyhow::ensure!(!clean.is_empty(), "package_name must not be empty");
    let db_path = af_db::get_db_path();
    let conn = af_db::get_conn()?;
    let (row, bumped_epoch) =
        set_selected_package_channel_and_invalidate_with_conn(&conn, clean, channel, updated_by)?;
    let lock_alias = af_models::resolve_package_lock_name(clean);
    if let Ok(mut cache) = PACKAGE_UPDATE_CACHE.lock() {
        let _ = sync_package_update_cache_generation(&mut cache, &db_path, &bumped_epoch);
        cache.retain(|k, _| !k.eq_ignore_ascii_case(clean) && !k.eq_ignore_ascii_case(lock_alias));
    }
    Ok(row)
}

/// Package inventory with job, lock and channel state but no launch URLs. A
/// corrupt lock, journal or catalog is an error, as in [`crate::get_packages`].
pub fn get_package_update_inventory() -> anyhow::Result<Vec<Package>> {
    crate::catalog::get_packages_core()
}

/// Tells the admin about an update found for the first time.
fn notify_update_available(pkg: &Package, record: &PackageUpdateRecord) {
    let label = if pkg.label.trim().is_empty() {
        &pkg.name
    } else {
        &pkg.label
    };
    insert_user_notification(
        1,
        "info",
        &format!("{} update available", label),
        &format!(
            "Installed {}, latest {}.",
            record.installed_version, record.latest_version
        ),
    );
}

fn is_checked_for_updates(pkg: &Package) -> bool {
    package_is_installed(pkg)
        && should_track_package_with_discovery(pkg, &af_models::package_for_discovery(pkg))
}

async fn refresh_one_package(pkg_id: &str) -> anyhow::Result<Option<PackageUpdateRecord>> {
    let wanted = pkg_id.trim().to_string();
    if wanted.is_empty() {
        return Ok(None);
    }
    let pkg = tokio::task::spawn_blocking(move || {
        get_package_update_inventory().map(|pkgs| {
            pkgs.into_iter()
                .find(|pkg| pkg.name == wanted)
                .filter(is_checked_for_updates)
        })
    })
    .await??;
    let Some(pkg) = pkg else {
        return Ok(None);
    };

    let client = build_github_http_client();
    let base_url = resolve_github_api_base_url();
    let (record, notify) = check_single_package(&client, &base_url, &pkg).await;
    if notify {
        notify_update_available(&pkg, &record);
    }
    Ok(Some(record))
}

/// Refreshes the update status of a single package by ID (`pkg_id`), updating both
/// [`PACKAGE_UPDATE_CACHE`] and the `app_updates` table in SQLite.
pub async fn refresh_package_update_by_id(pkg_id: &str) -> Option<PackageUpdateRecord> {
    refresh_one_package(pkg_id).await.ok().flatten()
}

/// Admin-initiated variant of [`refresh_package_update_by_id`] that bypasses
/// cached upstream observations older than 60 seconds.
pub async fn refresh_package_update_by_id_for_admin(pkg_id: &str) -> Option<PackageUpdateRecord> {
    with_admin_update_check(refresh_package_update_by_id(pkg_id)).await
}

/// [`refresh_package_update_by_id_for_admin`], but reports an unreadable
/// inventory as an error instead of as a package with nothing to check.
pub async fn try_refresh_package_update_by_id_for_admin(
    pkg_id: &str,
) -> anyhow::Result<Option<PackageUpdateRecord>> {
    with_admin_update_check(refresh_one_package(pkg_id)).await
}

/// Upper bound on packages checked at once. Each check may run a version
/// command and an upstream request, so this also bounds the extra requests that
/// can already be in flight when an upstream asks us to back off.
const MAX_CONCURRENT_PACKAGE_CHECKS: usize = 8;

/// Loads the packages to check together with everything their checks read from
/// the database. `only` restricts the result to those package names.
fn load_package_checks(
    only: Option<&HashSet<String>>,
) -> anyhow::Result<Vec<(Package, PackageCheckInputs)>> {
    // Taken before the inventory: if either changes from here on, the results
    // may describe a package set or channel that no longer exists.
    let lifecycle_snapshot = capture_package_lifecycle_snapshot();
    let packages = get_package_update_inventory()?;
    let mut previous = get_package_update_map();
    let mut channels = af_db::list_package_update_channels().unwrap_or_default();
    Ok(packages
        .into_iter()
        .filter(|pkg| only.is_none_or(|names| names.contains(&pkg.name)))
        .filter(is_checked_for_updates)
        .map(|pkg| {
            let inputs = PackageCheckInputs {
                lifecycle_snapshot: Some(lifecycle_snapshot.clone()),
                previous: previous.remove(&pkg.name),
                stable_floor: channels
                    .remove(pkg.name.trim())
                    .and_then(|row| row.stable_floor),
            };
            (pkg, inputs)
        })
        .collect())
}

/// Finished checks in catalog order. Notifications follow the same order, so
/// they wait until every check is done; dropping this sends the pending ones,
/// because a stored update is never announced again.
#[derive(Default)]
struct FinishedChecks(Vec<Option<(Package, PackageCheckOutcome)>>);

impl FinishedChecks {
    fn send_notifications(&mut self) {
        for (pkg, outcome) in self.0.iter_mut().flatten() {
            if std::mem::take(&mut outcome.notify) {
                notify_update_available(pkg, &outcome.record);
            }
        }
    }

    fn superseded(&self) -> HashSet<String> {
        self.0
            .iter()
            .flatten()
            .filter(|(_, outcome)| outcome.superseded)
            .map(|(pkg, _)| pkg.name.clone())
            .collect()
    }
}

impl Drop for FinishedChecks {
    fn drop(&mut self) {
        self.send_notifications();
    }
}

/// Checks `packages` with at most [`MAX_CONCURRENT_PACKAGE_CHECKS`] in progress.
async fn run_package_checks(
    client: &reqwest::Client,
    github_api_base: &str,
    packages: Vec<(Package, PackageCheckInputs)>,
) -> anyhow::Result<FinishedChecks> {
    let dpkg_names: Vec<String> = packages
        .iter()
        .filter_map(|(pkg, _)| {
            let probe_pkg = af_models::package_for_installed_probe(pkg);
            dpkg_package_for_installed_probe(&probe_pkg).map(str::to_string)
        })
        .collect();
    let fs_root = resolve_configured_fs_root();
    let dpkg = std::sync::Arc::new(
        batch_query_dpkg_versions(&dpkg_names, fs_root.as_deref(), Duration::from_secs(10)).await,
    );

    let mut finished = FinishedChecks::default();
    finished.0.resize_with(packages.len(), || None);
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PACKAGE_CHECKS));
    let cache_scope = UpstreamCacheScope::capture();
    let request_id = af_runner::current_runner_request_id();
    let mut checks = tokio::task::JoinSet::new();
    for (index, (pkg, inputs)) in packages.into_iter().enumerate() {
        let client = client.clone();
        let github_api_base = github_api_base.to_string();
        let dpkg = dpkg.clone();
        let limit = limit.clone();
        let check = cache_scope.run(async move {
            let _permit = limit.acquire_owned().await;
            let outcome =
                check_single_package_with(&client, &github_api_base, &pkg, inputs, &dpkg).await;
            (index, pkg, outcome)
        });
        let request_id = request_id.clone();
        checks.spawn(tracing::Instrument::in_current_span(async move {
            match request_id {
                Some(id) => af_runner::with_runner_request_id(id, check).await,
                None => check.await,
            }
        }));
    }
    while let Some(check) = checks.join_next().await {
        let (index, pkg, outcome) = check?;
        finished.0[index] = Some((pkg, outcome));
    }
    Ok(finished)
}

/// Inspects all installed packages, detects their local version via binary
/// `--version` / `dpkg-query` / version file where available, queries the
/// upstream GitHub release API (or `apt-cache` / `git ls-remote`), compares versions,
/// caches the results in [`PACKAGE_UPDATE_CACHE`] and `app_updates`, and returns the
/// records in catalog order.
///
/// Database state and `dpkg` versions are read once for all packages, and the
/// packages are then checked concurrently.
pub async fn refresh_all_package_updates() -> anyhow::Result<Vec<PackageUpdateRecord>> {
    // Inventory errors must remain unknown, never a successful empty check.
    // Journal/catalog/lock inspection can block, so keep it off the async thread.
    let packages = tokio::task::spawn_blocking(|| load_package_checks(None)).await??;
    let client = build_github_http_client();
    let base_url = resolve_github_api_base_url();
    let mut finished = run_package_checks(&client, &base_url, packages).await?;

    // An install, removal or channel switch during the run rejects every result
    // stored after it. Check those packages again, once, against the new state.
    let superseded = finished.superseded();
    if !superseded.is_empty() {
        let reloaded =
            tokio::task::spawn_blocking(move || load_package_checks(Some(&superseded))).await?;
        match reloaded {
            Ok(packages) => {
                let mut rechecked = run_package_checks(&client, &base_url, packages).await?;
                for (pkg, outcome) in rechecked.0.drain(..).flatten() {
                    let slot = finished
                        .0
                        .iter_mut()
                        .flatten()
                        .find(|(checked, _)| checked.name == pkg.name);
                    if let Some(slot) = slot {
                        *slot = (pkg, outcome);
                    }
                }
            }
            Err(error) => {
                tracing::warn!(error = %error, "packages changed during the update check and could not be checked again");
            }
        }
    }

    finished.send_notifications();
    Ok(std::mem::take(&mut finished.0)
        .into_iter()
        .flatten()
        .map(|(_, outcome)| outcome.record)
        .collect())
}

/// Admin-initiated variant of [`refresh_all_package_updates`] that bypasses
/// cached upstream observations older than 60 seconds.
pub async fn refresh_all_package_updates_for_admin() -> anyhow::Result<Vec<PackageUpdateRecord>> {
    with_admin_update_check(refresh_all_package_updates()).await
}

/// Spawns the background App Update Watcher task, running an initial check after a
/// 45-second delay and repeating every 6 hours (or `AETHERFLOW_UPDATE_WATCH_INTERVAL`).
pub fn start_app_update_watcher() {
    if APP_UPDATE_WATCHER_ACTIVE.swap(true, Ordering::SeqCst) {
        return;
    }

    let interval = resolve_update_watch_interval();

    crate::spawn_supervised("app update watcher", move || async move {
        tracing::info!(
            initial_delay_secs = 45,
            interval_secs = interval.as_secs(),
            "app update watcher initialized"
        );

        tokio::time::sleep(Duration::from_secs(45)).await;
        if let Err(error) = refresh_all_package_updates().await {
            tracing::warn!(error = %error, "application update watcher could not confirm inventory");
        }

        let mut ticker = tokio::time::interval(interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Consume immediate first tick
        ticker.tick().await;

        loop {
            ticker.tick().await;
            if let Err(error) = refresh_all_package_updates().await {
                tracing::warn!(error = %error, "application update watcher could not confirm inventory");
            }
        }
    });
}

pub(in crate::workers) fn resolve_update_watch_interval() -> Duration {
    if let Ok(raw) = env::var("AETHERFLOW_UPDATE_WATCH_INTERVAL") {
        let trimmed = raw.trim();
        if let Some(secs_str) = trimmed.strip_suffix('s') {
            if let Ok(s) = secs_str.parse::<u64>() {
                if s > 0 {
                    return Duration::from_secs(s);
                }
            }
        } else if let Some(mins_str) = trimmed.strip_suffix('m') {
            if let Ok(m) = mins_str.parse::<u64>() {
                if m > 0 {
                    return Duration::from_secs(m * 60);
                }
            }
        } else if let Some(hrs_str) = trimmed.strip_suffix('h') {
            if let Ok(h) = hrs_str.parse::<u64>() {
                if h > 0 {
                    return Duration::from_secs(h * 3600);
                }
            }
        } else if let Ok(s) = trimmed.parse::<u64>() {
            if s > 0 {
                return Duration::from_secs(s);
            }
        }
    }
    Duration::from_secs(6 * 3600)
}

pub(in crate::workers) fn resolve_github_api_base_url() -> String {
    if let Ok(raw) = env::var("AETHERFLOW_GITHUB_API_BASE_URL") {
        let trimmed = raw.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "https://api.github.com".to_string()
}

pub fn build_update_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .user_agent("AetherFlow-Updater")
        .build()
        .unwrap_or_default()
}

pub(in crate::workers) fn parse_effective_origin(
    url: &reqwest::Url,
) -> Option<(String, String, u16)> {
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url.host_str()?.to_ascii_lowercase();
    let effective_port = url.port().unwrap_or(match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    });
    Some((scheme, host, effective_port))
}

pub(in crate::workers) fn parse_effective_origin_str(raw: &str) -> Option<(String, String, u16)> {
    let parsed = if raw.starts_with("https://") || raw.starts_with("http://") {
        reqwest::Url::parse(raw).ok()?
    } else {
        reqwest::Url::parse(&format!("https://{}", raw)).ok()?
    };
    parse_effective_origin(&parsed)
}

pub fn should_attach_github_token(request_url: &str, configured_api_base: &str) -> bool {
    let Ok(req_url) = reqwest::Url::parse(request_url) else {
        return false;
    };
    let Some((req_scheme, req_host, req_port)) = parse_effective_origin(&req_url) else {
        return false;
    };

    let is_loopback = {
        let h = req_host
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        h == "127.0.0.1" || h == "localhost" || h == "::1"
    };

    // Reject plain http:// on non-loopback hosts
    if req_scheme != "https" && !is_loopback {
        return false;
    }

    // Reject untrusted third-party package registry hosts
    if req_host == "pypi.org"
        || req_host.ends_with(".pypi.org")
        || req_host == "files.pythonhosted.org"
        || req_host.ends_with(".pythonhosted.org")
        || req_host == "crates.io"
        || req_host.ends_with(".crates.io")
        || req_host == "registry.npmjs.org"
        || req_host.ends_with(".npmjs.org")
        || req_host == "gitlab.com"
        || req_host.ends_with(".gitlab.com")
        || req_host == "bitbucket.org"
        || req_host.ends_with(".bitbucket.org")
    {
        return false;
    }

    // 1. Built-in GitHub hosts: ONLY trust when scheme == "https" AND effective_port == 443!
    if req_scheme == "https"
        && req_port == 443
        && matches!(req_host.as_str(), "api.github.com" | "github.com")
    {
        return true;
    }

    // 2. Exact origin match with configured_api_base AND (https OR loopback)
    if let Some((base_scheme, base_host, base_port)) =
        parse_effective_origin_str(configured_api_base)
    {
        if req_scheme == base_scheme
            && req_host == base_host
            && req_port == base_port
            && (req_scheme == "https" || is_loopback)
        {
            return true;
        }
    }

    // 3. AF_TRUSTED_GITHUB_ORIGINS environment variable
    if req_scheme == "https" {
        if let Ok(trusted) = env::var("AF_TRUSTED_GITHUB_ORIGINS") {
            for entry in trusted.split(',') {
                let entry_trimmed = entry.trim();
                if entry_trimmed.is_empty() {
                    continue;
                }
                if let Some((e_scheme, e_host, e_port)) = parse_effective_origin_str(entry_trimmed)
                {
                    if req_scheme == e_scheme && req_host == e_host && req_port == e_port {
                        return true;
                    }
                }
            }
        }
    }

    false
}

pub fn is_trusted_github_api_url(url: &str, github_api_base: &str) -> bool {
    should_attach_github_token(url, github_api_base)
}

pub(in crate::workers) fn build_github_http_client() -> reqwest::Client {
    build_update_http_client()
}

fn sanitize_package_update_record_for_persistence(
    record: &PackageUpdateRecord,
) -> PackageUpdateRecord {
    let mut safe_record = record.clone();
    safe_record.release_url = af_release::lifecycle::sanitize_persisted_lifecycle_text(
        &sanitize_git_remote_url_for_display(&safe_record.release_url),
    );
    safe_record.error = af_release::lifecycle::sanitize_persisted_lifecycle_text(
        &public_update_error(&safe_record.error),
    );
    safe_record.source_key = sanitize_source_key_for_persistence(&safe_record.source_key);
    safe_record.latest_version =
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&safe_record.latest_version);
    safe_record.installed_version =
        af_release::lifecycle::sanitize_persisted_lifecycle_text(&safe_record.installed_version);
    safe_record
}

fn upsert_sanitized_package_update_on_conn(
    conn: &rusqlite::Connection,
    record: &PackageUpdateRecord,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO app_updates (package_name, installed_version, latest_version, update_available, update_url, checked_at, last_error, source_key)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(package_name) DO UPDATE SET
           installed_version = excluded.installed_version,
           latest_version = excluded.latest_version,
           update_available = excluded.update_available,
           update_url = excluded.update_url,
           checked_at = excluded.checked_at,
           last_error = excluded.last_error,
           source_key = excluded.source_key",
        params![
            record.package_id,
            record.installed_version,
            record.latest_version,
            record.update_available,
            record.release_url,
            record.checked_at,
            record.error,
            record.source_key,
        ],
    )
}

pub fn persist_package_update_record(record: &PackageUpdateRecord) {
    ensure_app_updates_columns();
    let safe_record = sanitize_package_update_record_for_persistence(record);

    if let Ok(conn) = af_db::get_conn() {
        let _ = upsert_sanitized_package_update_on_conn(&conn, &safe_record);
    }
}

pub(in crate::workers) fn persist_and_cache_package_update_for_epoch(
    record: &PackageUpdateRecord,
    probe_db_path: &str,
    probe_epoch: &str,
) -> bool {
    persist_and_cache_package_update_with_floor_for_epoch(
        record,
        &FloorChange::Keep,
        probe_db_path,
        probe_epoch,
    )
}

/// Returns whether the stored record announces an update for the first time.
pub(in crate::workers) fn persist_and_cache_package_update_with_floor_for_epoch(
    record: &PackageUpdateRecord,
    floor_change: &FloorChange,
    probe_db_path: &str,
    probe_epoch: &str,
) -> bool {
    store_package_update_for_epoch(record, floor_change, probe_db_path, probe_epoch)
        == StoreOutcome::Stored { notify: true }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::workers) enum StoreOutcome {
    Stored {
        notify: bool,
    },
    /// The database or lifecycle epoch moved on since the probe began.
    Superseded,
    /// The database refused the write.
    Unavailable,
}

pub(in crate::workers) fn store_package_update_for_epoch(
    record: &PackageUpdateRecord,
    floor_change: &FloorChange,
    probe_db_path: &str,
    probe_epoch: &str,
) -> StoreOutcome {
    if af_db::get_db_path() != probe_db_path {
        return StoreOutcome::Superseded;
    }

    let safe_record = sanitize_package_update_record_for_persistence(record);
    let db_prev_update_available = {
        let Ok(conn) = af_db::get_conn() else {
            return StoreOutcome::Unavailable;
        };
        ensure_app_updates_columns_with_connection(&conn);
        let _ = af_db::ensure_package_update_channels_schema(&conn);

        if conn.execute_batch("BEGIN IMMEDIATE").is_err() {
            return StoreOutcome::Unavailable;
        }

        let live_db_path = af_db::get_db_path();
        let live_epoch = read_package_lifecycle_epoch_on_conn(&conn);
        if live_db_path != probe_db_path
            || !package_lifecycle_epoch_matches(&live_epoch, probe_epoch)
        {
            let _ = conn.execute_batch("ROLLBACK");
            drop(conn);
            if live_db_path == probe_db_path {
                if let Ok(mut cache) = PACKAGE_UPDATE_CACHE.lock() {
                    let _ = sync_package_update_cache_generation(
                        &mut cache,
                        &live_db_path,
                        &live_epoch,
                    );
                }
            }
            return StoreOutcome::Superseded;
        }

        let prev_avail = conn
            .query_row(
                "SELECT COALESCE(update_available, 0) FROM app_updates WHERE package_name = ?1",
                params![safe_record.package_id],
                |r| r.get::<_, bool>(0),
            )
            .ok();

        if upsert_sanitized_package_update_on_conn(&conn, &safe_record).is_err() {
            let _ = conn.execute_batch("ROLLBACK");
            return StoreOutcome::Unavailable;
        }

        let floor_res = match floor_change {
            FloorChange::Keep => Ok(()),
            FloorChange::Set(floor) => {
                let safe_floor = af_release::lifecycle::sanitize_persisted_lifecycle_text(floor);
                if safe_floor.trim().is_empty() {
                    Ok(())
                } else {
                    af_db::set_package_stable_floor_with_conn(
                        &conn,
                        &safe_record.package_id,
                        Some(&safe_floor),
                    )
                }
            }
            FloorChange::Clear => {
                af_db::set_package_stable_floor_with_conn(&conn, &safe_record.package_id, None)
            }
        };
        if floor_res.is_err() {
            let _ = conn.execute_batch("ROLLBACK");
            return StoreOutcome::Unavailable;
        }

        if conn.execute_batch("COMMIT").is_err() {
            let _ = conn.execute_batch("ROLLBACK");
            return StoreOutcome::Unavailable;
        }

        prev_avail
    };

    // From here on the row is stored; without the cache only the notice is lost.
    let Ok(mut cache) = PACKAGE_UPDATE_CACHE.lock() else {
        return StoreOutcome::Stored { notify: false };
    };
    let is_current = sync_package_update_cache_generation(&mut cache, probe_db_path, probe_epoch);
    if !is_current {
        return StoreOutcome::Stored { notify: false };
    }

    let prev_update_available = cache
        .get(&safe_record.package_id)
        .map(|prev| prev.update_available)
        .or(db_prev_update_available)
        .unwrap_or(false);
    cache.insert(safe_record.package_id.clone(), safe_record.clone());

    StoreOutcome::Stored {
        notify: !prev_update_available && safe_record.update_available,
    }
}

#[allow(dead_code)]
pub(in crate::workers) fn persist_and_cache_package_update(record: &PackageUpdateRecord) -> bool {
    let (db_path, snapshot_epoch) = capture_package_lifecycle_snapshot();
    persist_and_cache_package_update_for_epoch(record, &db_path, &snapshot_epoch)
}

#[cfg(test)]
mod watcher_parity_tests {
    use super::*;
    use crate::inventory_regressions::{isolated, Fixture};

    #[test]
    fn stale_probe_epoch_cannot_resurrect_removed_package_in_sqlite_or_cache() {
        if !isolated(
            "workers::package_updates::watcher::watcher_parity_tests::stale_probe_epoch_cannot_resurrect_removed_package_in_sqlite_or_cache",
        ) {
            return;
        }
        let _fixture = Fixture::new();
        af_db::init_db().unwrap();
        ensure_app_updates_columns();

        let (probe_db_path, probe_epoch) = capture_package_lifecycle_snapshot();
        assert_eq!(probe_epoch, "");

        // Seed and warm cache at initial epoch, then simulate concurrent removal + epoch bump.
        let initial_record = PackageUpdateRecord {
            package_id: "sonarr".to_string(),
            installed: true,
            installed_version: "4.0.0".to_string(),
            latest_version: "4.0.0".to_string(),
            update_available: false,
            release_url: String::new(),
            checked_at: "2026-11-26T00:00:00Z".to_string(),
            error: String::new(),
            source_key: String::new(),
        };
        assert!(!persist_and_cache_package_update_for_epoch(
            &initial_record,
            &probe_db_path,
            &probe_epoch
        ));
        assert!(get_package_update_map().contains_key("sonarr"));

        {
            let conn = af_db::get_conn().unwrap();
            conn.execute("DELETE FROM app_updates WHERE package_name = 'sonarr'", [])
                .unwrap();
            conn.execute(
                "INSERT INTO system_config (key, value, updated_at)
                 VALUES ('package_lifecycle_epoch', '1', CURRENT_TIMESTAMP)
                 ON CONFLICT(key) DO UPDATE SET value = '1', updated_at = CURRENT_TIMESTAMP",
                [],
            )
            .unwrap();
        }

        // In-flight probe started at probe_epoch ("") finishes after epoch advanced to "1".
        let stale_record = PackageUpdateRecord {
            package_id: "sonarr".to_string(),
            installed: true,
            installed_version: "4.0.0".to_string(),
            latest_version: "4.1.0".to_string(),
            update_available: true,
            release_url: "https://github.com/Sonarr/Sonarr/releases/tag/v4.1.0".to_string(),
            checked_at: "2026-11-27T00:00:00Z".to_string(),
            error: String::new(),
            source_key: String::new(),
        };
        let notify =
            persist_and_cache_package_update_for_epoch(&stale_record, &probe_db_path, &probe_epoch);
        assert!(
            !notify,
            "stale probe epoch must never emit an update notification"
        );

        let sqlite_count: i64 = af_db::get_conn()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM app_updates WHERE package_name = 'sonarr'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            sqlite_count, 0,
            "stale probe epoch must not resurrect removed package in SQLite app_updates"
        );
        assert!(
            !PACKAGE_UPDATE_CACHE.lock().unwrap().contains_key("sonarr"),
            "stale probe epoch must not resurrect removed package in PACKAGE_UPDATE_CACHE"
        );
        assert!(!get_package_update_map().contains_key("sonarr"));

        // Mismatched DB path must also abort without writing SQLite or cache.
        let wrong_db_record = PackageUpdateRecord {
            package_id: "lidarr".to_string(),
            installed: true,
            installed_version: "2.0.0".to_string(),
            latest_version: "2.1.0".to_string(),
            update_available: true,
            release_url: String::new(),
            checked_at: "2026-11-27T00:00:00Z".to_string(),
            error: String::new(),
            source_key: String::new(),
        };
        assert!(!persist_and_cache_package_update_for_epoch(
            &wrong_db_record,
            "/tmp/non-matching-db-path.sqlite",
            "1"
        ));
        assert!(!get_package_update_map().contains_key("lidarr"));

        // Fresh probe captured at current epoch ("1") persists, caches, and notifies once.
        let (fresh_db_path, fresh_epoch) = capture_package_lifecycle_snapshot();
        assert_eq!(fresh_epoch, "1");
        let fresh_record = PackageUpdateRecord {
            package_id: "radarr".to_string(),
            installed: true,
            installed_version: "5.0.0".to_string(),
            latest_version: "5.1.0".to_string(),
            update_available: true,
            release_url: "https://github.com/Radarr/Radarr/releases/tag/v5.1.0".to_string(),
            checked_at: "2026-11-27T00:01:00Z".to_string(),
            error: String::new(),
            source_key: String::new(),
        };
        assert!(persist_and_cache_package_update_for_epoch(
            &fresh_record,
            &fresh_db_path,
            &fresh_epoch
        ));
        assert!(
            !persist_and_cache_package_update_for_epoch(
                &fresh_record,
                &fresh_db_path,
                &fresh_epoch
            ),
            "repeated persist with update_available=true must not re-notify"
        );
        let map = get_package_update_map();
        assert!(map.contains_key("radarr"));
        assert!(!map.contains_key("sonarr"));
    }

    #[test]
    fn set_selected_channel_and_invalidate_is_atomic_and_blocks_stale_floor_probe() {
        if !isolated(
            "workers::package_updates::watcher::watcher_parity_tests::set_selected_channel_and_invalidate_is_atomic_and_blocks_stale_floor_probe",
        ) {
            return;
        }
        let _fixture = Fixture::new();
        af_db::init_db().unwrap();
        ensure_app_updates_columns();

        // Setup: installed=nightly, selected=stable, cached app_updates row present.
        af_db::set_selected_package_channel("jellyseerr", "nightly", "admin").unwrap();
        af_db::record_installed_package_channel("jellyseerr", "nightly", "admin").unwrap();
        af_db::set_selected_package_channel("jellyseerr", "stable", "admin").unwrap();
        {
            let conn = af_db::get_conn().unwrap();
            conn.execute(
                "INSERT INTO app_updates (package_name, installed_version, latest_version, update_available, update_url, checked_at, last_error, source_key)
                 VALUES ('jellyseerr', 'abc1234', '2.0.0', 0, 'https://example.invalid', '2026-12-17T00:00:00Z', '', 'github|fallenbagel/jellyseerr|stable')",
                [],
            )
            .unwrap();
        }
        let (probe_db_path, probe_epoch) = capture_package_lifecycle_snapshot();
        assert!(get_package_update_map().contains_key("jellyseerr"));

        // Admin switches selection back to nightly atomically with invalidation + epoch bump.
        let updated =
            set_selected_package_channel_and_invalidate("jellyseerr", "nightly", "admin").unwrap();
        assert_eq!(updated.selected_channel, "nightly");
        assert_eq!(updated.installed_channel.as_deref(), Some("nightly"));
        assert_eq!(updated.stable_floor, None);

        // Verify epoch bumped and app_updates invalidated.
        let (_, new_epoch) = capture_package_lifecycle_snapshot();
        assert_ne!(new_epoch, probe_epoch);
        {
            let conn = af_db::get_read_conn().unwrap();
            let (sk, lv, avail): (String, String, i64) = conn
                .query_row(
                    "SELECT source_key, latest_version, update_available FROM app_updates WHERE package_name = 'jellyseerr'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .unwrap();
            assert!(sk.is_empty());
            assert!(lv.is_empty());
            assert_eq!(avail, 0);
        }

        // In-flight probe captured before the switch cannot commit app_updates OR a stale floor.
        let stale_rec = PackageUpdateRecord {
            package_id: "jellyseerr".to_string(),
            installed: true,
            installed_version: "abc1234".to_string(),
            latest_version: "2.0.0".to_string(),
            update_available: false,
            release_url: String::new(),
            checked_at: "2026-12-17T00:01:00Z".to_string(),
            error: String::new(),
            source_key: "github|fallenbagel/jellyseerr|stable".to_string(),
        };
        assert!(!persist_and_cache_package_update_with_floor_for_epoch(
            &stale_rec,
            &FloorChange::Set("2.0.0".to_string()),
            &probe_db_path,
            &probe_epoch,
        ));
        let row = af_db::get_package_update_channel("jellyseerr")
            .unwrap()
            .unwrap();
        assert_eq!(row.selected_channel, "nightly");
        assert_eq!(row.stable_floor, None);
    }
}

#[cfg(all(test, unix))]
mod parallel_refresh_tests {
    use super::*;
    use crate::inventory_regressions::{isolated, Fixture};
    use std::sync::{atomic::AtomicUsize, Arc};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const MODULE: &str = "workers::package_updates::watcher::parallel_refresh_tests";

    /// A GitHub API stand-in that counts requests and how many overlap.
    #[derive(Default)]
    struct Upstream {
        hits: AtomicUsize,
        open: AtomicUsize,
        most_open: AtomicUsize,
    }

    impl Upstream {
        /// Answers every request with `respond(request_path)`: a delay, then a
        /// full HTTP response. Runs on its own thread, as a remote host would.
        fn start(
            respond: impl Fn(&str) -> (Duration, String) + Send + Sync + 'static,
        ) -> (Arc<Self>, String) {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            env::set_var("AETHERFLOW_GITHUB_API_BASE_URL", &base);
            let upstream = Arc::new(Self::default());
            let (served, respond) = (upstream.clone(), Arc::new(respond));
            let serve = async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                while let Ok((mut socket, _)) = listener.accept().await {
                    let (served, respond) = (served.clone(), respond.clone());
                    tokio::spawn(async move {
                        let mut buffer = vec![0u8; 8192];
                        let read = socket.read(&mut buffer).await.unwrap_or(0);
                        let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                        let path = request.split_whitespace().nth(1).unwrap_or_default();
                        served.hits.fetch_add(1, Ordering::SeqCst);
                        let open = served.open.fetch_add(1, Ordering::SeqCst) + 1;
                        served.most_open.fetch_max(open, Ordering::SeqCst);
                        let (delay, response) = respond(path);
                        tokio::time::sleep(delay).await;
                        served.open.fetch_sub(1, Ordering::SeqCst);
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            };
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap()
                    .block_on(serve)
            });
            (upstream, base)
        }

        fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    fn release_response(version: &str) -> String {
        let body = format!(
            r#"[{{"tag_name":"v{version}","html_url":"https://github.com/demo/demo/releases/tag/v{version}"}}]"#
        );
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// Installs GitHub-tracked packages, each at version 1.0.0.
    fn install_github_packages(fixture: &Fixture, names: &[String]) {
        let mut automation = serde_json::Map::new();
        let mut packages = Vec::new();
        for name in names {
            let dir = fixture.root.join("opt").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(".af-version"), "1.0.0\n").unwrap();
            let program = dir.join(name);
            fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(
                &program,
                <fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
            )
            .unwrap();
            fixture.install(name);
            packages.push(Fixture::package(name, "systemd", name));
            automation.insert(
                name.clone(),
                serde_json::json!({
                    "update_source": "github",
                    "update_repo": format!("demo/{name}"),
                    "version_command": ["cat", format!("/opt/{name}/.af-version")]
                }),
            );
        }
        fixture.write_packages(&packages);
        fs::write(
            &fixture.automation,
            serde_json::Value::Object(automation).to_string(),
        )
        .unwrap();
        ensure_app_updates_columns();
    }

    fn notification_titles() -> Vec<String> {
        let conn = af_db::get_conn().unwrap();
        let mut statement = conn
            .prepare("SELECT title FROM notifications ORDER BY id")
            .unwrap();
        let titles = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        titles
    }

    fn package_ids(records: &[PackageUpdateRecord]) -> Vec<&str> {
        records.iter().map(|r| r.package_id.as_str()).collect()
    }

    /// Names whose catalog order is not alphabetical.
    fn names(count: usize) -> Vec<String> {
        (0..count)
            .map(|n| format!("demo{:02}", count - n))
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn refresh_runs_in_parallel_and_keeps_order_admin_window_and_notifications() {
        if !isolated(&format!(
            "{MODULE}::refresh_runs_in_parallel_and_keeps_order_admin_window_and_notifications"
        )) {
            return;
        }
        let fixture = Fixture::new();
        let names = names(12);
        install_github_packages(&fixture, &names);
        // The first packages in the catalog answer last.
        let (upstream, base) = Upstream::start(|path| {
            let number: u64 = path
                .split_once("demo/demo")
                .and_then(|(_, rest)| rest.get(..2)?.parse().ok())
                .unwrap_or(0);
            (
                Duration::from_millis(number * 10),
                release_response("1.1.0"),
            )
        });
        for name in &names {
            github_release_cache().insert(
                github_release_cache_key_for_channel(&base, &format!("demo/{name}"), "stable"),
                (
                    "1.0.0".into(),
                    String::new(),
                    Instant::now(),
                    "2026-12-11T05:55:00Z".into(),
                ),
            );
        }

        // Three minutes old: fresh enough for the background check only.
        let age = Duration::from_secs(180);
        let background = with_simulated_cache_age(age, refresh_all_package_updates())
            .await
            .unwrap();
        assert_eq!(package_ids(&background), names);
        assert!(background.iter().all(|r| r.latest_version == "1.0.0"));
        assert_eq!(upstream.hits(), 0);
        assert!(notification_titles().is_empty());

        let admin = with_simulated_cache_age(age, refresh_all_package_updates_for_admin())
            .await
            .unwrap();
        assert_eq!(package_ids(&admin), names);
        for record in &admin {
            assert_eq!(record.installed_version, "1.0.0", "{record:?}");
            assert_eq!(record.latest_version, "1.1.0", "{record:?}");
            assert!(record.update_available && record.error.is_empty());
        }
        assert_eq!(upstream.hits(), names.len());
        let most_open = upstream.most_open.load(Ordering::SeqCst);
        assert!(
            (2..=MAX_CONCURRENT_PACKAGE_CHECKS).contains(&most_open),
            "{most_open} requests overlapped"
        );
        let expected: Vec<String> = names
            .iter()
            .map(|name| format!("{name} update available"))
            .collect();
        assert_eq!(notification_titles(), expected);

        // Known updates are not announced again.
        refresh_all_package_updates_for_admin().await.unwrap();
        assert_eq!(notification_titles(), expected);
        let stored = get_package_update_map();
        assert!(names.iter().all(|name| stored[name].update_available));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_rate_limit_stops_every_check_that_has_not_started_its_request() {
        if !isolated(&format!(
            "{MODULE}::a_rate_limit_stops_every_check_that_has_not_started_its_request"
        )) {
            return;
        }
        let fixture = Fixture::new();
        let names = names(30);
        install_github_packages(&fixture, &names);
        let (upstream, _) = Upstream::start(|_| {
            (
                Duration::from_millis(20),
                "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            )
        });
        let records = refresh_all_package_updates_for_admin().await.unwrap();
        assert_eq!(package_ids(&records), names);
        assert!(records.iter().all(|r| {
            r.installed_version == "1.0.0"
                && !r.update_available
                && r.error == "Latest version could not be confirmed"
        }));
        assert!(
            (1..=MAX_CONCURRENT_PACKAGE_CHECKS).contains(&upstream.hits()),
            "{} requests were sent",
            upstream.hits()
        );
        assert!(notification_titles().is_empty());
        let sent = upstream.hits();
        refresh_all_package_updates().await.unwrap();
        assert_eq!(upstream.hits(), sent, "backoff was ignored");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_lifecycle_change_during_the_run_does_not_lose_results() {
        if !isolated(&format!(
            "{MODULE}::a_lifecycle_change_during_the_run_does_not_lose_results"
        )) {
            return;
        }
        let fixture = Fixture::new();
        let names = names(10);
        install_github_packages(&fixture, &names);
        let changed = AtomicBool::new(false);
        Upstream::start(move |_| {
            if !changed.swap(true, Ordering::SeqCst) {
                invalidate_package_update_for_channel_change("unrelated");
            }
            (Duration::from_millis(5), release_response("1.1.0"))
        });
        let records = refresh_all_package_updates().await.unwrap();
        assert_eq!(package_ids(&records), names);
        let stored = load_previous_package_update_records();
        for name in &names {
            assert!(
                stored
                    .get(name)
                    .is_some_and(|r| r.latest_version == "1.1.0"),
                "{name} was not stored"
            );
        }
        assert_eq!(notification_titles().len(), names.len());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn unknown_inventory_is_an_error_and_apt_packages_share_one_dpkg_process() {
        if !isolated(&format!(
            "{MODULE}::unknown_inventory_is_an_error_and_apt_packages_share_one_dpkg_process"
        )) {
            return;
        }
        let fixture = Fixture::new();
        let names = names(9);
        install_apt_packages(&fixture, &names);
        let records = refresh_all_package_updates().await.unwrap();
        assert_eq!(package_ids(&records), names);
        for record in &records {
            assert_eq!(record.installed_version, "1.0-1", "{record:?}");
            assert_eq!(record.latest_version, "1.1-1", "{record:?}");
            assert!(record.update_available);
        }
        let calls = fs::read_to_string(fixture.root.join("dpkg-calls")).unwrap();
        assert_eq!(calls, "dpkg-query\n");

        assert!(try_refresh_package_update_by_id_for_admin("absent")
            .await
            .unwrap()
            .is_none());
        assert_eq!(
            try_refresh_package_update_by_id_for_admin(&names[0])
                .await
                .unwrap()
                .unwrap()
                .installed_version,
            "1.0-1"
        );
        let lock = fixture.root.join(format!("install/.{}.lock", names[0]));
        fs::remove_file(&lock).unwrap();
        fs::create_dir(&lock).unwrap();
        assert!(refresh_all_package_updates().await.is_err());
        assert!(try_refresh_package_update_by_id_for_admin(&names[0])
            .await
            .is_err());
        assert!(refresh_package_update_by_id(&names[0]).await.is_none());
    }

    /// Installs APT packages at 1.0-1 with 1.1-1 as the candidate.
    fn install_apt_packages(fixture: &Fixture, names: &[String]) {
        let automation: serde_json::Map<String, serde_json::Value> = names
            .iter()
            .map(|name| {
                fixture.install(name);
                let entry = serde_json::json!({"update_source": "apt", "update_package": name});
                (name.clone(), entry)
            })
            .collect();
        let packages: Vec<_> = names
            .iter()
            .map(|name| Fixture::package(name, "systemd", name))
            .collect();
        fixture.write_packages(&packages);
        fs::write(
            &fixture.automation,
            serde_json::Value::Object(automation).to_string(),
        )
        .unwrap();
        fixture.command(
            "dpkg-query",
            &format!(
                "echo dpkg-query >> '{}'\nwhile [ \"$1\" != -- ]; do case \"$1\" in -f=*) format=$1;; esac; shift; done\nshift\ncase \"$format\" in *Package*) for name; do printf '%s\\tinstalled\\t1.0-1\\n' \"$name\"; done;; *) echo 'installed 1.0-1';; esac\n",
                fixture.root.join("dpkg-calls").display()
            ),
        );
        fixture.command(
            "apt-cache",
            "printf '%s:\\n  Installed: 1.0-1\\n  Candidate: 1.1-1\\n' \"$2\"\n",
        );
        ensure_app_updates_columns();
    }

    /// Forgets every earlier observation, so a run has to make all its requests.
    fn forget_observations(base: &str) {
        github_release_cache().clear();
        clear_github_etag_cache();
        clear_github_budget_for_origin(base);
        let conn = af_db::get_conn().unwrap();
        conn.execute("DELETE FROM app_updates", []).unwrap();
        PACKAGE_UPDATE_CACHE.lock().unwrap().clear();
    }

    /// The check as it was before the parallel refresh, for a GitHub-tracked
    /// package without channels: its own database reads, then the installed
    /// probe, then the upstream one.
    async fn check_sequentially(
        client: &reqwest::Client,
        base: &str,
        pkg: &Package,
    ) -> PackageUpdateRecord {
        let discovery_pkg = af_models::package_for_discovery(pkg);
        let probe_pkg = af_models::package_for_installed_probe(pkg);
        let name = pkg.name.clone();
        let (snapshot, previous, floor) = tokio::task::spawn_blocking(move || {
            let snapshot = capture_package_lifecycle_snapshot();
            let previous = get_package_update_map().remove(&name);
            let floor = af_db::get_package_update_channel(&name).unwrap();
            (snapshot, previous, floor.and_then(|row| row.stable_floor))
        })
        .await
        .unwrap();
        let installed = detect_installed_version(&probe_pkg).await;
        let latest = detect_latest_version(client, base, &discovery_pkg).await;
        let observed_at = latest.as_ref().unwrap().2.clone();
        let mut record = build_package_update_record_for_source(
            base,
            "github",
            &pkg.name,
            true,
            installed,
            latest.map(|(version, url, _)| (version, url)),
            previous.as_ref(),
            observed_at,
            &canonical_update_source_key(base, &discovery_pkg),
        );
        let floor_change = apply_channel_update_decision(
            pkg,
            "github",
            &discovery_pkg.selected_channel,
            &probe_pkg.selected_channel,
            floor.as_deref(),
            true,
            true,
            true,
            true,
            &mut record,
        );
        let stored = record.clone();
        tokio::task::spawn_blocking(move || {
            persist_and_cache_package_update_with_floor_for_epoch(
                &stored,
                &floor_change,
                &snapshot.0,
                &snapshot.1,
            )
        })
        .await
        .unwrap();
        record
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "benchmark"]
    async fn bench_2b_refresh_all() {
        if !crate::catalog::cache_tests::isolated(&format!("{MODULE}::bench_2b_refresh_all")) {
            return;
        }
        let fixture = Fixture::new();
        // 24 GitHub-tracked packages whose version command takes about as long
        // as the upstream request.
        let names = names(24);
        install_github_packages(&fixture, &names);
        let mut automation = serde_json::Map::new();
        for name in &names {
            fs::remove_file(fixture.root.join(format!("opt/{name}/.af-version"))).unwrap();
            fixture.command(&format!("{name}-version"), "sleep 0.015\necho 1.0.0\n");
            automation.insert(
                name.clone(),
                serde_json::json!({
                    "update_source": "github",
                    "update_repo": format!("demo/{name}"),
                    "version_command": [format!("{name}-version"), "--version"]
                }),
            );
        }
        fs::write(
            &fixture.automation,
            serde_json::Value::Object(automation).to_string(),
        )
        .unwrap();
        let (upstream, base) =
            Upstream::start(|_| (Duration::from_millis(15), release_response("1.1.0")));

        forget_observations(&base);
        let started = Instant::now();
        let client = build_github_http_client();
        let mut before_records = Vec::new();
        for pkg in crate::get_packages().unwrap() {
            if is_checked_for_updates(&pkg) {
                before_records.push(check_sequentially(&client, &base, &pkg).await);
            }
        }
        let before = started.elapsed();
        assert_eq!(upstream.hits(), names.len());

        forget_observations(&base);
        let started = Instant::now();
        let after_records = refresh_all_package_updates().await.unwrap();
        let after = started.elapsed();
        assert_eq!(upstream.hits(), names.len() * 2);
        assert_eq!(package_ids(&after_records), names);
        for (before, after) in before_records.into_iter().zip(&after_records) {
            assert!(after.update_available);
            let before = PackageUpdateRecord {
                checked_at: after.checked_at.clone(),
                ..before
            };
            assert_eq!(
                serde_json::to_value(before).unwrap(),
                serde_json::to_value(after).unwrap()
            );
        }
        println!(
            "bench_2b refresh of 24 packages: BEFORE {before:?} AFTER {after:?} ratio {:.1}x",
            before.as_secs_f64() / after.as_secs_f64()
        );
    }
}
