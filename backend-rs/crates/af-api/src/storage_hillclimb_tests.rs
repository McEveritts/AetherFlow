use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = env::temp_dir().join(format!("af-storage-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn mounted_fileshare_routes_reject_suspended_accounts_before_filesystem_access() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    use axum::http::Request;
    use tower::ServiceExt;
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    let conn = af_db::get_conn().unwrap();
    conn.execute(
        "INSERT INTO users(id, username, role) VALUES(694, 'suspended-share-admin', 'admin')",
        [],
    )
    .unwrap();
    conn.execute("INSERT INTO user_quotas(user_id, username, quota_bytes, used_bytes, status) VALUES(694, 'suspended-share-admin', 100, 0, 'suspended')", []).unwrap();
    drop(conn);
    let (token, _) = crate::auth::create_standard_jwt(694, &HeaderMap::new()).unwrap();
    let app = crate::routes::build_router();
    for (method, path) in [
        ("GET", "/api/v1/auth/fileshare"),
        ("GET", "/api/v1/auth/fileshare/download/missing.txt"),
        ("GET", "/api/v1/admin/fileshare/download/missing.txt"),
        ("DELETE", "/api/v1/admin/fileshare/missing.txt"),
        ("POST", "/api/v1/admin/fileshare/upload"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("Authorization", format!("Bearer {token}"))
                    .header("X-Requested-With", "XMLHttpRequest")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{method} {path}");
    }
}

#[test]
fn fileshare_capability_rejects_directory_and_leaf_symlink_escapes() {
    use std::os::unix::fs::symlink;
    let root = Scratch::new();
    let outside = Scratch::new();
    fs::write(outside.0.join("secret.txt"), b"outside").unwrap();
    symlink(&outside.0, root.0.join("escape")).unwrap();
    symlink(outside.0.join("secret.txt"), root.0.join("secret.txt")).unwrap();
    assert!(fileshare_directory(&root.0, "escape").is_err());
    assert!(fileshare_directory(&root.0, "../escape").is_err());
    let browser = fileshare_directory(&root.0, "").unwrap();
    assert!(browser.open_file("secret.txt").is_err());
    assert!(browser.begin_replace("secret.txt").is_err());
    assert_eq!(fs::read(outside.0.join("secret.txt")).unwrap(), b"outside");
}

#[test]
fn concurrent_same_name_uploads_never_publish_interleaved_or_partial_content() {
    let root = Scratch::new();
    let mut sessions = HashMap::new();
    assert!(!append_fileshare_chunk(
        &mut sessions,
        &root.0,
        1,
        "first",
        "",
        "media.txt",
        0,
        2,
        b"first-"
    )
    .unwrap());
    assert!(!append_fileshare_chunk(
        &mut sessions,
        &root.0,
        1,
        "second",
        "",
        "media.txt",
        0,
        2,
        b"second-"
    )
    .unwrap());
    assert!(!root.0.join("media.txt").exists());
    assert!(append_fileshare_chunk(
        &mut sessions,
        &root.0,
        1,
        "first",
        "",
        "media.txt",
        1,
        2,
        b"complete"
    )
    .unwrap());
    assert!(append_fileshare_chunk(
        &mut sessions,
        &root.0,
        1,
        "second",
        "",
        "media.txt",
        1,
        2,
        b"complete"
    )
    .is_err());
    assert_eq!(
        fs::read(root.0.join("media.txt")).unwrap(),
        b"first-complete"
    );
    assert!(sessions.is_empty());
}

#[test]
fn executable_magic_split_across_chunks_is_rejected_before_publication() {
    let root = Scratch::new();
    let mut sessions = HashMap::new();
    append_fileshare_chunk(
        &mut sessions,
        &root.0,
        1,
        "exec",
        "",
        "innocent.txt",
        0,
        2,
        b"\x7f",
    )
    .unwrap();
    assert!(append_fileshare_chunk(
        &mut sessions,
        &root.0,
        1,
        "exec",
        "",
        "innocent.txt",
        1,
        2,
        b"ELFpayload"
    )
    .is_err());
    assert!(!root.0.join("innocent.txt").exists());
    assert!(sessions.is_empty());
}

#[tokio::test]
async fn browser_backup_proof_rejects_bad_password_and_binds_single_get_to_session_and_file() {
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    use tower::ServiceExt;
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    let root = Scratch::new();
    env::set_var("AETHERFLOW_BACKUP_DIR", &root.0);
    let name = "proof.sqlite";
    let temporary = root.0.join("proof.uploading");
    let conn = rusqlite::Connection::open(&temporary).unwrap();
    conn.execute_batch(
        "CREATE TABLE retained(value TEXT); INSERT INTO retained VALUES ('private backup');",
    )
    .unwrap();
    drop(conn);
    let checksum = compute_file_sha256(&temporary).unwrap();
    finalize_assembled_backup_upload(&root.0, name, &temporary, &root.0.join(name), &checksum)
        .unwrap();
    let conn = af_db::get_conn().unwrap();
    conn.execute("INSERT INTO users(id, username, role, password_hash) VALUES(676, 'backup-contract', 'admin', ?1)", params![bcrypt::hash("fixture-password", 4).unwrap()]).unwrap();
    drop(conn);
    let (token, _) = crate::auth::create_standard_jwt(676, &HeaderMap::new()).unwrap();
    let (other, _) = crate::auth::create_standard_jwt(676, &HeaderMap::new()).unwrap();
    let app = crate::routes::build_router();
    let url = format!("/api/v1/admin/backup/download/{name}");
    let request = |method: &str, url: &str, token: &str| {
        axum::http::Request::builder()
            .method(method)
            .uri(url)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
    };
    let denied = app
        .clone()
        .oneshot(
            request("POST", &url, &token)
                .header("X-Reauth-Password", "wrong")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    assert!(denied.headers().get(header::SET_COOKIE).is_none());
    let issued = app
        .clone()
        .oneshot(
            request("POST", &url, &token)
                .header("X-Reauth-Password", "fixture-password")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(issued.status(), StatusCode::OK);
    let set_cookie = issued.headers()[header::SET_COOKIE].to_str().unwrap();
    for attribute in [
        "HttpOnly",
        "SameSite=Strict",
        "Max-Age=60",
        "Path=/api/v1/admin/backup/download/",
    ] {
        assert!(set_cookie.contains(attribute), "{set_cookie}");
    }
    assert!(!set_cookie.contains("fixture-password"));
    let cookie = set_cookie.split(';').next().unwrap().to_string();
    let body = axum::body::to_bytes(issued.into_body(), 1000)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["url"],
        url
    );
    for (wrong_url, session) in [
        (url.clone(), other.as_str()),
        (
            "/api/v1/admin/backup/download/other.sqlite".into(),
            token.as_str(),
        ),
    ] {
        let denied = app
            .clone()
            .oneshot(
                request("GET", &wrong_url, session)
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }
    let response = app
        .clone()
        .oneshot(
            request("GET", &url, &token)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["X-Checksum-SHA256"], checksum);
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(&body[..], &fs::read(root.0.join(name)).unwrap());
    let replay = app
        .clone()
        .oneshot(
            request("GET", &url, &token)
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::FORBIDDEN);
    let cli = app
        .oneshot(
            request("GET", &url, &token)
                .header("X-Reauth-Password", "fixture-password")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cli.status(), StatusCode::OK);
}

#[tokio::test]
async fn interrupted_fileshare_publish_recovery_releases_phantom_owner_and_reconciles_replacements()
{
    use crate::plugins::tests::{ensure_shared_test_db, run_plugin_test_in_subprocess};
    if run_plugin_test_in_subprocess() {
        return;
    }
    ensure_shared_test_db();
    let root = Scratch::new();
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "INSERT INTO users(id,username) VALUES(720,'crash-owner'),(721,'other-publisher')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO user_quotas(user_id,username,quota_bytes,used_bytes,status)
             VALUES(720,'crash-owner',8192,0,'active'),(721,'other-publisher',8192,0,'active')",
            [],
        )
        .unwrap();
    }

    let upload = |user, name: &str, size: usize| {
        let conn = af_db::get_conn().unwrap();
        append_fileshare_chunk_with(
            &mut HashMap::new(),
            &root.0,
            user,
            &uuid::Uuid::new_v4().simple().to_string(),
            "",
            name,
            0,
            1,
            &vec![b'a'; size],
            |session| accounting::publish(&conn, &root.0, user, session),
        )
    };
    let used_of = |uid: i64| -> i64 {
        af_db::get_conn()
            .unwrap()
            .query_row(
                "SELECT used_bytes FROM user_quotas WHERE user_id=?1",
                [uid],
                |row| row.get(0),
            )
            .unwrap()
    };
    let pending_count = || -> i64 {
        af_db::get_conn()
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM fileshare_pending_publishes",
                [],
                |row| row.get(0),
            )
            .unwrap()
    };

    // 1. Simulate crash between SQLite reservation and disk commit on first publish.
    {
        let conn = af_db::get_conn().unwrap();
        accounting::reserve_publish(&conn, &root.0, 720, "", "phantom.txt", 3072).unwrap();
    }
    assert_eq!(used_of(720), 3072);
    assert_eq!(pending_count(), 1);
    assert!(!root.0.join("phantom.txt").exists());
    // Before startup recovery, another user is blocked by the phantom owner row.
    assert!(upload(721, "phantom.txt", 100).is_err());

    // Startup reconciliation deletes the phantom owner row, refunds quota, and clears pending state.
    crate::storage::recover_fileshare_pending_publishes().await;
    assert_eq!(used_of(720), 0);
    assert_eq!(pending_count(), 0);
    let phantom_rows: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM fileshare_objects WHERE filename='phantom.txt'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(phantom_rows, 0);
    // Another user can now publish cleanly to the released filename.
    assert!(upload(721, "phantom.txt", 512).unwrap());
    assert_eq!(used_of(721), 512);
    assert_eq!(fs::metadata(root.0.join("phantom.txt")).unwrap().len(), 512);

    // 2. Simulate crash AFTER disk commit on first publish (before post-commit cleanup).
    {
        let conn = af_db::get_conn().unwrap();
        accounting::reserve_publish(&conn, &root.0, 720, "", "committed-first.txt", 2048).unwrap();
    }
    fs::write(root.0.join("committed-first.txt"), vec![b'b'; 2048]).unwrap();
    assert_eq!(used_of(720), 2048);
    assert_eq!(pending_count(), 1);
    crate::storage::recover_fileshare_pending_publishes().await;
    assert_eq!(used_of(720), 2048);
    assert_eq!(pending_count(), 0);
    let (owner, size): (i64, i64) = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT user_id, size_bytes FROM fileshare_objects WHERE filename='committed-first.txt'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((owner, size), (720, 2048));

    // 3. Simulate crash BEFORE commit_replace on growing replacement (2048 -> 3072).
    {
        let conn = af_db::get_conn().unwrap();
        accounting::reserve_publish(&conn, &root.0, 720, "", "committed-first.txt", 3072).unwrap();
    }
    assert_eq!(used_of(720), 3072);
    assert_eq!(pending_count(), 1);
    crate::storage::recover_fileshare_pending_publishes().await;
    assert_eq!(used_of(720), 2048);
    assert_eq!(pending_count(), 0);
    let (owner, size): (i64, i64) = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT user_id, size_bytes FROM fileshare_objects WHERE filename='committed-first.txt'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((owner, size), (720, 2048));

    // 4. Simulate crash AFTER commit_replace on shrinking replacement (2048 -> 1024).
    {
        let conn = af_db::get_conn().unwrap();
        accounting::reserve_publish(&conn, &root.0, 720, "", "committed-first.txt", 1024).unwrap();
    }
    fs::write(root.0.join("committed-first.txt"), vec![b'c'; 1024]).unwrap();
    assert_eq!(used_of(720), 2048);
    crate::storage::recover_fileshare_pending_publishes().await;
    assert_eq!(used_of(720), 1024);
    assert_eq!(pending_count(), 0);
    let size: i64 = af_db::get_conn()
        .unwrap()
        .query_row(
            "SELECT size_bytes FROM fileshare_objects WHERE filename='committed-first.txt'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(size, 1024);
}
