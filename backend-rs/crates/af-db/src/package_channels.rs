use af_models::{normalize_selected_channel, UPDATE_CHANNEL_NIGHTLY, UPDATE_CHANNEL_STABLE};
use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;

pub const PACKAGE_UPDATE_CHANNELS_SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS package_update_channels (
        package_name      TEXT PRIMARY KEY,
        selected_channel  TEXT NOT NULL DEFAULT 'stable' CHECK (selected_channel IN ('stable','nightly')),
        installed_channel TEXT CHECK (installed_channel IS NULL OR installed_channel IN ('stable','nightly')),
        stable_floor      TEXT,
        updated_at        TEXT NOT NULL,
        updated_by        TEXT NOT NULL DEFAULT ''
    );
";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PackageUpdateChannelRow {
    pub package_name: String,
    pub selected_channel: String,
    pub installed_channel: Option<String>,
    pub stable_floor: Option<String>,
    pub updated_at: String,
    pub updated_by: String,
}

fn has_table(conn: &Connection) -> anyhow::Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='package_update_channels')",
        [],
        |row| row.get(0),
    )?)
}

pub fn ensure_package_update_channels_schema(conn: &Connection) -> anyhow::Result<()> {
    conn.execute_batch(PACKAGE_UPDATE_CHANNELS_SCHEMA)?;
    Ok(())
}

fn clean_package_name(package_name: &str) -> anyhow::Result<&str> {
    let clean = package_name.trim();
    anyhow::ensure!(!clean.is_empty(), "package_name must not be empty");
    Ok(clean)
}

fn row_from_sqlite(row: &rusqlite::Row<'_>) -> rusqlite::Result<PackageUpdateChannelRow> {
    Ok(PackageUpdateChannelRow {
        package_name: row.get(0)?,
        selected_channel: row.get(1)?,
        installed_channel: row.get(2)?,
        stable_floor: row.get(3)?,
        updated_at: row.get(4)?,
        updated_by: row.get(5)?,
    })
}

pub fn get_package_update_channel_with_conn(
    conn: &Connection,
    package_name: &str,
) -> anyhow::Result<Option<PackageUpdateChannelRow>> {
    let clean = clean_package_name(package_name)?;
    if !has_table(conn)? {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            "SELECT package_name, selected_channel, installed_channel, stable_floor, updated_at, updated_by
             FROM package_update_channels
             WHERE package_name = ?1",
            params![clean],
            row_from_sqlite,
        )
        .optional()?)
}

pub fn get_package_update_channel(
    package_name: &str,
) -> anyhow::Result<Option<PackageUpdateChannelRow>> {
    let conn = crate::get_read_conn()?;
    get_package_update_channel_with_conn(&conn, package_name)
}

pub fn list_package_update_channels_with_conn(
    conn: &Connection,
) -> anyhow::Result<HashMap<String, PackageUpdateChannelRow>> {
    if !has_table(conn)? {
        return Ok(HashMap::new());
    }
    let mut stmt = conn.prepare(
        "SELECT package_name, selected_channel, installed_channel, stable_floor, updated_at, updated_by
         FROM package_update_channels",
    )?;
    let rows = stmt.query_map([], row_from_sqlite)?;
    let mut map = HashMap::new();
    for row in rows {
        let entry = row?;
        map.insert(entry.package_name.clone(), entry);
    }
    Ok(map)
}

pub fn list_package_update_channels() -> anyhow::Result<HashMap<String, PackageUpdateChannelRow>> {
    let conn = crate::get_read_conn()?;
    list_package_update_channels_with_conn(&conn)
}

/// Upserts `selected_channel`, `updated_at`, and `updated_by` for `package_name`.
/// Switching to `nightly` (or changing `selected_channel`) clears `stable_floor`.
pub fn set_selected_package_channel_with_conn(
    conn: &Connection,
    package_name: &str,
    channel: &str,
    updated_by: &str,
) -> anyhow::Result<PackageUpdateChannelRow> {
    let clean = clean_package_name(package_name)?;
    let normalized = normalize_selected_channel(channel).map_err(anyhow::Error::msg)?;
    ensure_package_update_channels_schema(conn)?;
    let now = Utc::now().to_rfc3339();
    let actor = updated_by.trim();
    conn.execute(
        "INSERT INTO package_update_channels
            (package_name, selected_channel, installed_channel, stable_floor, updated_at, updated_by)
         VALUES (?1, ?2, NULL, NULL, ?3, ?4)
         ON CONFLICT(package_name) DO UPDATE SET
            selected_channel = excluded.selected_channel,
            stable_floor = CASE
                WHEN excluded.selected_channel = ?5 THEN NULL
                WHEN package_update_channels.selected_channel != excluded.selected_channel THEN NULL
                ELSE package_update_channels.stable_floor
            END,
            updated_at = excluded.updated_at,
            updated_by = excluded.updated_by",
        params![clean, normalized, now, actor, UPDATE_CHANNEL_NIGHTLY],
    )?;
    get_package_update_channel_with_conn(conn, clean)?
        .ok_or_else(|| anyhow::anyhow!("failed to read back package_update_channels row"))
}

pub fn set_selected_package_channel(
    package_name: &str,
    channel: &str,
    updated_by: &str,
) -> anyhow::Result<PackageUpdateChannelRow> {
    let conn = crate::get_conn()?;
    set_selected_package_channel_with_conn(&conn, package_name, channel, updated_by)
}

/// Records `installed_channel` after a successful install, reinstall, or update job
/// and clears `stable_floor`. Existing `selected_channel` is preserved when a row
/// already exists.
pub fn record_installed_package_channel_with_conn(
    conn: &Connection,
    package_name: &str,
    channel: &str,
    updated_by: &str,
) -> anyhow::Result<()> {
    let clean = clean_package_name(package_name)?;
    let normalized = normalize_selected_channel(channel).map_err(anyhow::Error::msg)?;
    ensure_package_update_channels_schema(conn)?;
    let now = Utc::now().to_rfc3339();
    let actor = updated_by.trim();
    conn.execute(
        "INSERT INTO package_update_channels
            (package_name, selected_channel, installed_channel, stable_floor, updated_at, updated_by)
         VALUES (?1, ?2, ?2, NULL, ?3, ?4)
         ON CONFLICT(package_name) DO UPDATE SET
            installed_channel = excluded.installed_channel,
            stable_floor = NULL,
            updated_at = excluded.updated_at",
        params![clean, normalized, now, actor],
    )?;
    Ok(())
}

pub fn record_installed_package_channel(
    package_name: &str,
    channel: &str,
    updated_by: &str,
) -> anyhow::Result<()> {
    let conn = crate::get_conn()?;
    record_installed_package_channel_with_conn(&conn, package_name, channel, updated_by)
}

/// Clears `installed_channel` (to NULL) and `stable_floor` after a successful remove,
/// preserving `selected_channel`.
pub fn clear_installed_package_channel_with_conn(
    conn: &Connection,
    package_name: &str,
) -> anyhow::Result<()> {
    let clean = clean_package_name(package_name)?;
    if !has_table(conn)? {
        return Ok(());
    }
    let now = Utc::now().to_rfc3339();
    conn.execute(
        "UPDATE package_update_channels
         SET installed_channel = NULL,
             stable_floor = NULL,
             updated_at = ?2
         WHERE package_name = ?1",
        params![clean, now],
    )?;
    Ok(())
}

pub fn clear_installed_package_channel(package_name: &str) -> anyhow::Result<()> {
    let conn = crate::get_conn()?;
    clear_installed_package_channel_with_conn(&conn, package_name)
}

/// Sets (`Some(version)`) or clears (`None`) the `stable_floor` column for `package_name`.
/// Setting a floor only updates an existing row where `selected_channel = 'stable'` and
/// `installed_channel = 'nightly'`; it never inserts a row or writes to other channel states.
pub fn set_package_stable_floor_with_conn(
    conn: &Connection,
    package_name: &str,
    floor: Option<&str>,
) -> anyhow::Result<()> {
    let clean = clean_package_name(package_name)?;
    let now = Utc::now().to_rfc3339();
    match floor.map(str::trim).filter(|s| !s.is_empty()) {
        Some(value) => {
            if !has_table(conn)? {
                return Ok(());
            }
            conn.execute(
                "UPDATE package_update_channels
                 SET stable_floor = ?2,
                     updated_at = ?3
                 WHERE package_name = ?1
                   AND selected_channel = ?4
                   AND installed_channel = ?5",
                params![
                    clean,
                    value,
                    now,
                    UPDATE_CHANNEL_STABLE,
                    UPDATE_CHANNEL_NIGHTLY
                ],
            )?;
        }
        None => {
            if !has_table(conn)? {
                return Ok(());
            }
            conn.execute(
                "UPDATE package_update_channels
                 SET stable_floor = NULL,
                     updated_at = ?2
                 WHERE package_name = ?1 AND stable_floor IS NOT NULL",
                params![clean, now],
            )?;
        }
    }
    Ok(())
}

pub fn set_package_stable_floor(package_name: &str, floor: Option<&str>) -> anyhow::Result<()> {
    let conn = crate::get_conn()?;
    set_package_stable_floor_with_conn(&conn, package_name, floor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem_conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        ensure_package_update_channels_schema(&conn).unwrap();
        conn
    }

    #[test]
    fn no_row_returns_none_and_empty_list() {
        let conn = mem_conn();
        assert!(get_package_update_channel_with_conn(&conn, "sonarr")
            .unwrap()
            .is_none());
        assert!(list_package_update_channels_with_conn(&conn)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn selection_upsert_and_floor_clearing_rules() {
        let conn = mem_conn();
        let row =
            set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "alice").unwrap();
        assert_eq!(row.package_name, "sonarr");
        assert_eq!(row.selected_channel, "nightly");
        assert_eq!(row.installed_channel, None);
        assert_eq!(row.stable_floor, None);
        assert_eq!(row.updated_by, "alice");
        assert!(!row.updated_at.is_empty());

        record_installed_package_channel_with_conn(&conn, "sonarr", "nightly", "alice").unwrap();
        let installed = get_package_update_channel_with_conn(&conn, "sonarr")
            .unwrap()
            .unwrap();
        assert_eq!(installed.selected_channel, "nightly");
        assert_eq!(installed.installed_channel.as_deref(), Some("nightly"));
        assert_eq!(installed.stable_floor, None);

        // Switch back to stable; set a floor; idempotent stable re-select preserves the floor.
        set_selected_package_channel_with_conn(&conn, "sonarr", "stable", "bob").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        let with_floor = get_package_update_channel_with_conn(&conn, "sonarr")
            .unwrap()
            .unwrap();
        assert_eq!(with_floor.selected_channel, "stable");
        assert_eq!(with_floor.installed_channel.as_deref(), Some("nightly"));
        assert_eq!(with_floor.stable_floor.as_deref(), Some("4.0.10"));

        set_selected_package_channel_with_conn(&conn, "sonarr", "stable", "bob").unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor
                .as_deref(),
            Some("4.0.10")
        );

        // Switching to nightly clears stable_floor while preserving installed_channel.
        let back_to_nightly =
            set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "carol").unwrap();
        assert_eq!(back_to_nightly.selected_channel, "nightly");
        assert_eq!(
            back_to_nightly.installed_channel.as_deref(),
            Some("nightly")
        );
        assert_eq!(back_to_nightly.stable_floor, None);
        assert_eq!(back_to_nightly.updated_by, "carol");
    }

    #[test]
    fn install_clears_floor_and_remove_clears_installed_but_keeps_selection() {
        let conn = mem_conn();
        set_selected_package_channel_with_conn(&conn, "jellyseerr", "nightly", "admin").unwrap();
        record_installed_package_channel_with_conn(&conn, "jellyseerr", "nightly", "admin")
            .unwrap();
        set_selected_package_channel_with_conn(&conn, "jellyseerr", "stable", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "jellyseerr", Some("2.0.0")).unwrap();

        // Successful update to stable records installed_channel=stable and clears stable_floor.
        record_installed_package_channel_with_conn(&conn, "jellyseerr", "stable", "admin").unwrap();
        let updated = get_package_update_channel_with_conn(&conn, "jellyseerr")
            .unwrap()
            .unwrap();
        assert_eq!(updated.selected_channel, "stable");
        assert_eq!(updated.installed_channel.as_deref(), Some("stable"));
        assert_eq!(updated.stable_floor, None);

        // Re-install nightly, select stable to set a floor, then remove:
        // installed_channel and stable_floor both become NULL while selection is kept.
        record_installed_package_channel_with_conn(&conn, "jellyseerr", "nightly", "admin")
            .unwrap();
        set_selected_package_channel_with_conn(&conn, "jellyseerr", "stable", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "jellyseerr", Some("2.1.0")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "jellyseerr")
                .unwrap()
                .unwrap()
                .stable_floor
                .as_deref(),
            Some("2.1.0")
        );
        clear_installed_package_channel_with_conn(&conn, "jellyseerr").unwrap();
        let removed_stable = get_package_update_channel_with_conn(&conn, "jellyseerr")
            .unwrap()
            .unwrap();
        assert_eq!(removed_stable.selected_channel, "stable");
        assert_eq!(removed_stable.installed_channel, None);
        assert_eq!(removed_stable.stable_floor, None);

        // Removing a nightly-selected app also keeps selected_channel=nightly and clears installed_channel.
        set_selected_package_channel_with_conn(&conn, "jellyseerr", "nightly", "admin").unwrap();
        record_installed_package_channel_with_conn(&conn, "jellyseerr", "nightly", "admin")
            .unwrap();
        clear_installed_package_channel_with_conn(&conn, "jellyseerr").unwrap();
        let removed = get_package_update_channel_with_conn(&conn, "jellyseerr")
            .unwrap()
            .unwrap();
        assert_eq!(removed.selected_channel, "nightly");
        assert_eq!(removed.installed_channel, None);
        assert_eq!(removed.stable_floor, None);
    }

    #[test]
    fn stable_floor_only_updates_leaving_nightly_and_never_inserts() {
        let conn = mem_conn();

        // 1. Missing row: setting floor must NOT insert a row.
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        assert!(get_package_update_channel_with_conn(&conn, "sonarr")
            .unwrap()
            .is_none());

        // 2. selected=stable, installed=NULL: must NOT write floor.
        set_selected_package_channel_with_conn(&conn, "sonarr", "stable", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor,
            None
        );

        // 3. selected=stable, installed=stable: must NOT write floor.
        record_installed_package_channel_with_conn(&conn, "sonarr", "stable", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor,
            None
        );

        // 4. selected=nightly, installed=stable: must NOT write floor.
        set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor,
            None
        );

        // 5. selected=nightly, installed=nightly: must NOT write floor.
        record_installed_package_channel_with_conn(&conn, "sonarr", "nightly", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor,
            None
        );

        // 6. selected=stable, installed=nightly: floor IS written, and None clears it.
        set_selected_package_channel_with_conn(&conn, "sonarr", "stable", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.10")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor
                .as_deref(),
            Some("4.0.10")
        );
        set_package_stable_floor_with_conn(&conn, "sonarr", None).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor,
            None
        );

        // 7. After switching back to nightly, a late probe cannot write a stale floor.
        set_selected_package_channel_with_conn(&conn, "sonarr", "nightly", "admin").unwrap();
        set_package_stable_floor_with_conn(&conn, "sonarr", Some("4.0.11")).unwrap();
        assert_eq!(
            get_package_update_channel_with_conn(&conn, "sonarr")
                .unwrap()
                .unwrap()
                .stable_floor,
            None
        );
    }

    #[test]
    fn rejects_invalid_channel_names_and_empty_package() {
        let conn = mem_conn();
        assert!(set_selected_package_channel_with_conn(&conn, "sonarr", "beta", "admin").is_err());
        assert!(set_selected_package_channel_with_conn(&conn, "", "nightly", "admin").is_err());
        assert!(
            record_installed_package_channel_with_conn(&conn, "sonarr", "edge", "admin").is_err()
        );
        // Check constraint enforced at SQLite layer too.
        assert!(conn
            .execute(
                "INSERT INTO package_update_channels (package_name, selected_channel, updated_at)
                 VALUES ('bad', 'beta', '2026-12-17T00:00:00Z')",
                [],
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO package_update_channels (package_name, selected_channel, installed_channel, updated_at)
                 VALUES ('bad2', 'stable', 'canary', '2026-12-17T00:00:00Z')",
                [],
            )
            .is_err());
    }

    #[test]
    fn init_db_creates_package_update_channels_table() {
        struct DbEnvGuard(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for DbEnvGuard {
            fn drop(&mut self) {
                for (key, prev) in &self.0 {
                    match prev {
                        Some(val) => std::env::set_var(key, val),
                        None => std::env::remove_var(key),
                    }
                }
            }
        }

        let _guard = crate::tests::TEST_DB_MUTEX
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _env_guard = DbEnvGuard(
            ["DB_PATH", "AF_DB_PATH", "AETHERFLOW_DB_PATH"]
                .into_iter()
                .map(|k| (k, std::env::var_os(k)))
                .collect(),
        );
        std::env::remove_var("AF_DB_PATH");
        std::env::remove_var("AETHERFLOW_DB_PATH");
        let dir = std::env::temp_dir().join(format!("af-db-ch-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let db_file = dir.join("channels.sqlite");
        let _ = std::fs::remove_file(&db_file);
        std::env::set_var("DB_PATH", &db_file);
        crate::init_db().unwrap();

        let row = set_selected_package_channel("radarr", "nightly", "admin").unwrap();
        assert_eq!(row.selected_channel, "nightly");
        let all = list_package_update_channels().unwrap();
        assert_eq!(all.get("radarr").unwrap().selected_channel, "nightly");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
