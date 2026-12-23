use super::TempTestDir;
use crate::*;
use rusqlite::Connection;
use std::fs;

#[cfg(unix)]
#[test]
fn sqlite_connection_substitution_is_rejected_after_original_name_is_restored() {
    let temporary = TempTestDir::new("sqlite-restored-name-substitution");
    let database = temporary.path().join("live.sqlite");
    let substitute = temporary.path().join("substitute.sqlite");
    let saved = temporary.path().join("saved.sqlite");
    for (path, marker) in [(&database, "original"), (&substitute, "substitute")] {
        let connection = Connection::open(path).unwrap();
        connection
            .execute("CREATE TABLE identity (value TEXT)", [])
            .unwrap();
        connection
            .execute("INSERT INTO identity VALUES (?1)", [marker])
            .unwrap();
    }
    let existing_connection = Connection::open(&database).unwrap();
    existing_connection
        .query_row("PRAGMA schema_version", [], |row| row.get::<_, i64>(0))
        .unwrap();
    let expected_database = database.clone();
    let saved_before = saved.clone();
    let substitute_before = substitute.clone();
    crate::snapshot::set_pre_sqlite_connect_hook(Some(Box::new(move |path| {
        if path == expected_database {
            fs::rename(path, &saved_before).unwrap();
            fs::rename(&substitute_before, path).unwrap();
        }
    })));
    let expected_database = database.clone();
    crate::snapshot::set_post_sqlite_connect_hook(Some(Box::new(move |path| {
        if path == expected_database {
            fs::rename(path, &substitute).unwrap();
            fs::rename(&saved, path).unwrap();
        }
    })));
    let destination = temporary.path().join("output/snapshot.sqlite");
    let result = snapshot_sqlite_database(
        &database,
        &destination,
        "snapshot.sqlite",
        &SnapshotOptions::default(),
    );
    crate::snapshot::set_pre_sqlite_connect_hook(None);
    crate::snapshot::set_post_sqlite_connect_hook(None);
    drop(existing_connection);
    assert!(result.unwrap_err().is_security_rejection());
    assert!(!destination.exists());
}
