use super::package_discovery::{candidate_cli_sqlite_dbs, source_key_matches_channel};
use crate::cli::{resolve_package_lock_name, GlobalOptions};
use crate::error::{CliError, CliResult};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppUpdateGateRow {
    pub(crate) latest_version: String,
    pub(crate) update_available: bool,
    pub(crate) last_error: String,
    pub(crate) source_key: String,
}

fn query_app_update_gate_row_from_sqlite(db_path: &Path, pkg_id: &str) -> Option<AppUpdateGateRow> {
    if !db_path.is_file() {
        return None;
    }
    let conn = af_release::fs_security::open_sqlite_isolated_readonly(db_path).ok()?;
    let sql = "SELECT COALESCE(latest_version, ''),
                      COALESCE(update_available, 0),
                      COALESCE(last_error, ''),
                      COALESCE(source_key, '')
               FROM app_updates
               WHERE LOWER(package_name) = LOWER(?1)
               LIMIT 1";
    conn.query_row(sql, [pkg_id], |r| {
        Ok(AppUpdateGateRow {
            latest_version: r.get::<_, String>(0)?,
            update_available: r.get::<_, i64>(1)? != 0,
            last_error: r.get::<_, String>(2)?,
            source_key: r.get::<_, String>(3)?,
        })
    })
    .ok()
}

pub(crate) fn load_cli_app_update_gate_row(
    global: &GlobalOptions,
    pkg_id: &str,
) -> Option<AppUpdateGateRow> {
    let lock_name = resolve_package_lock_name(pkg_id);
    for db_path in candidate_cli_sqlite_dbs(global) {
        if let Some(row) = query_app_update_gate_row_from_sqlite(&db_path, lock_name)
            .or_else(|| query_app_update_gate_row_from_sqlite(&db_path, pkg_id.trim()))
        {
            return Some(row);
        }
    }
    None
}

pub(crate) fn normalize_gate_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return None;
    }
    let stripped = if (trimmed.starts_with('v') || trimmed.starts_with('V'))
        && trimmed[1..].starts_with(|c: char| c.is_ascii_digit())
    {
        &trimmed[1..]
    } else {
        trimmed
    };
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

fn channel_switch_refusal_message(
    pkg: &str,
    effective_channel: &str,
    installed_channel: &str,
) -> String {
    if installed_channel == af_models::UPDATE_CHANNEL_NIGHTLY
        && effective_channel == af_models::UPDATE_CHANNEL_STABLE
    {
        format!(
            "{pkg} stays on its Nightly build until a newer Stable release is available (AetherFlow never downgrades). To return to Stable now, uninstall and install {pkg}."
        )
    } else {
        format!(
            "No Nightly build that can replace the installed Stable build of {pkg} is available yet."
        )
    }
}

/// Verifies that SQLite `app_updates` confirms an eligible channel-switching
/// update for `pkg` on `effective_channel`. Returns the normalized
/// `latest_version` when confirmed, or a `CliError::Validation` refusal.
pub(crate) fn ensure_channel_switch_confirmed_in_app_updates(
    global: &GlobalOptions,
    pkg: &str,
    effective_channel: &str,
    installed_channel: &str,
) -> CliResult<String> {
    let refuse = || {
        Err(CliError::Validation(channel_switch_refusal_message(
            pkg,
            effective_channel,
            installed_channel,
        )))
    };

    let Some(row) = load_cli_app_update_gate_row(global, pkg) else {
        return refuse();
    };
    if !row.last_error.trim().is_empty() {
        return refuse();
    }
    if !source_key_matches_channel(&row.source_key, effective_channel) {
        return refuse();
    }
    if !row.update_available {
        return refuse();
    }
    let Some(norm_latest) = normalize_gate_version(&row.latest_version) else {
        return refuse();
    };
    Ok(norm_latest)
}

/// Verifies that the resolved target version matches the confirmed
/// `app_updates.latest_version` before dispatching a channel switch.
pub(crate) fn ensure_channel_switch_target_matches(
    pkg: &str,
    effective_channel: &str,
    resolved_target: &str,
    confirmed_norm_latest: &str,
) -> CliResult<()> {
    let norm_target = normalize_gate_version(resolved_target);
    if norm_target.as_deref() != Some(confirmed_norm_latest) {
        return Err(CliError::Validation(format!(
            "Refusing channel switch for {pkg}: target version '{resolved_target}' does not match the confirmed {effective_channel} update version '{confirmed_norm_latest}'."
        )));
    }
    Ok(())
}
