use super::*;
use axum::http::Request;
use http_body_util::BodyExt;
use tower::ServiceExt;

#[tokio::test]
async fn mounted_media_aliases_enforce_requested_intermediate_and_target_read_policy() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use std::os::unix::fs::symlink;

    let fixture = HttpFixture::new();
    let initialized = request_json(
        fixture.router(),
        "POST",
        "/mcbrowser/directory",
        serde_json::json!({"path": "target"}),
    )
    .await;
    assert_eq!(initialized.status(), StatusCode::CREATED);
    af_db::get_conn()
        .unwrap()
        .execute("INSERT INTO mcbrowser_policies (user_id) VALUES (1)", [])
        .unwrap();
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        4,
        4,
        image::Rgba([255, 0, 0, 255]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    fs::write(
        fixture.user_root().join("target/photo.png"),
        png.into_inner(),
    )
    .unwrap();
    fs::write(
        fixture.user_root().join("target/table.csv"),
        b"name,value\nalice,7\n",
    )
    .unwrap();
    fs::write(
        fixture.user_root().join("target/captions.vtt"),
        b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nhello\n",
    )
    .unwrap();
    symlink("target", fixture.user_root().join("hop")).unwrap();
    symlink("hop", fixture.user_root().join("links")).unwrap();
    symlink("links/photo.png", fixture.user_root().join("leaf.png")).unwrap();
    let endpoints = [
        "/mcbrowser/media?path=links/photo.png",
        "/mcbrowser/media-info?path=links/photo.png",
        "/mcbrowser/media?path=leaf.png",
        "/mcbrowser/media-info?path=leaf.png",
        "/mcbrowser/thumbnail?path=links/photo.png",
        "/mcbrowser/preview/thumb?path=links/photo.png",
        "/mcbrowser/preview/big?path=links/photo.png",
        "/mcbrowser/csv?path=links/table.csv",
        "/mcbrowser/subtitle?path=links/captions.vtt",
    ];
    for denied_path in [None, Some("links"), Some("hop"), Some("target")] {
        {
            let connection = af_db::get_conn().unwrap();
            connection
                .execute("DELETE FROM mcbrowser_policy_rules WHERE user_id = 1", [])
                .unwrap();
            if let Some(path) = denied_path {
                connection.execute(
                    "INSERT INTO mcbrowser_policy_rules (user_id, rule_order, path, allow) VALUES (1, 0, ?1, 0)",
                    [path],
                ).unwrap();
            }
        }
        for endpoint in endpoints {
            let response =
                request_json(fixture.router(), "GET", endpoint, serde_json::Value::Null).await;
            let expected = if denied_path.is_some() {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::OK
            };
            assert_eq!(response.status(), expected, "{endpoint}: {denied_path:?}");
            let body = response.into_body().collect().await.unwrap().to_bytes();
            if denied_path.is_some() {
                let text = std::str::from_utf8(&body).unwrap();
                assert!(!text.contains("alice,7"));
                assert!(!text.contains("hello"));
            } else if endpoint.starts_with("/mcbrowser/media-info?") {
                let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let alias = endpoint.split_once("path=").unwrap().1;
                assert_eq!(payload["path"], alias);
                assert_eq!(payload["name"], alias.rsplit('/').next().unwrap());
                assert_eq!(payload["kind"], "file");
                assert_eq!(payload["resolution"]["width"], 4);
                assert_eq!(payload["resolution"]["height"], 4);
            } else if endpoint.starts_with("/mcbrowser/media?") {
                assert_eq!(
                    body.as_ref(),
                    fs::read(fixture.user_root().join("target/photo.png")).unwrap()
                );
            }
        }
    }
}

struct TransportServer {
    child: tokio::process::Child,
    output: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStdout>>,
    origin: String,
}

impl TransportServer {
    async fn start(directory: &Path) -> Self {
        use tokio::io::AsyncBufReadExt;
        let mut cmd = tokio::process::Command::new(env::current_exe().unwrap());
        crate::test_subprocess::configure_tokio_command(&mut cmd);
        let mut child = cmd
            .args([
                "--ignored",
                "--exact",
                "mcbrowser::http_tests::disposable_mcbrowser_transport_server",
                "--nocapture",
            ])
            .env("AF_MCBROWSER_TRANSPORT_FIXTURE", directory)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = tokio::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let mut server = Self {
            child,
            output,
            origin: String::new(),
        };
        let address = server.wait_for_marker("MCBROWSER_ACCEPTANCE_READY ").await;
        let address: std::net::SocketAddr = address.parse().unwrap();
        assert!(address.ip().is_loopback());
        server.origin = format!("http://{address}");
        server
    }

    async fn wait_for_marker(&mut self, marker: &str) -> String {
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(line) = self.output.next_line().await.unwrap() {
                if let Some(position) = line.find(marker) {
                    return line[position + marker.len()..].trim().to_string();
                }
            }
            panic!("acceptance subprocess exited before {marker}");
        })
        .await
        .expect("acceptance subprocess marker deadline")
    }

    async fn crash(&mut self) {
        self.child.kill().await.unwrap();
        assert!(!self.child.wait().await.unwrap().success());
    }
}

async fn transport_body_progress(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if request.headers().get("x-acceptance-publication").is_some() {
        let response = next.run(request).await;
        println!(
            "MCBROWSER_ACCEPTANCE_PUBLICATION {}",
            response.status().as_u16()
        );
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
        return response;
    }
    if request.headers().get("x-acceptance-interrupt").is_none() {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let monitored = async_stream::stream! {
        let mut stream = body.into_data_stream();
        while let Some(frame) = stream.next().await {
            yield frame;
            println!("MCBROWSER_ACCEPTANCE_BODY_PROGRESS");
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
        }
    };
    next.run(Request::from_parts(parts, Body::from_stream(monitored)))
        .await
}

#[tokio::test]
#[ignore = "Subprocess-only loopback fixture exercised by real_http_upload_survives_process_crash"]
async fn disposable_mcbrowser_transport_server() {
    let directory = PathBuf::from(env::var_os("AF_MCBROWSER_TRANSPORT_FIXTURE").unwrap());
    assert_eq!(directory.parent(), Some(env::temp_dir().as_path()));
    assert!(directory
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("af-mcbrowser-http-"));
    assert!(directory.join("test.sqlite").is_file());
    env::set_var("DB_PATH", directory.join("test.sqlite"));
    env::set_var("AF_MCBROWSER_ROOT", directory.join("files"));
    af_db::init_db().unwrap();
    let browser_acceptance = env::var("AF_MCBROWSER_BROWSER_ACCEPTANCE").as_deref() == Ok("1");
    if browser_acceptance {
        let connection = af_db::get_conn().unwrap();
        connection
            .execute_batch(
                "INSERT OR IGNORE INTO users (id, username, role) VALUES (1, 'alice', 'user');
             INSERT OR IGNORE INTO user_quotas (user_id, username, quota_bytes, used_bytes, status)
             VALUES (1, 'alice', 1073741824, 0, 'active');",
            )
            .unwrap();
        policy::ensure_policy_tables(&connection).unwrap();
        connection
            .execute(
                "INSERT OR IGNORE INTO mcbrowser_policies (user_id, perm_execute) VALUES (1, 1)",
                [],
            )
            .unwrap();
    }
    let mut application = Router::new().nest(
        "/api/v1/auth",
        router()
            .layer(Extension(AuthUser {
                user_id: 1,
                username: "alice".to_string(),
                role: "user".to_string(),
                jti: "transport-fixture".to_string(),
                plugin_id: None,
                plugin_scopes: Vec::new(),
            }))
            .layer(axum::middleware::from_fn(transport_body_progress)),
    );
    if browser_acceptance {
        application = application
            .route("/api/v1/auth/session", axum::routing::get(|| async {
                Json(serde_json::json!({"id":1,"username":"alice","email":"alice@example.invalid","role":"user","avatar_url":"","is_oauth":false,"totp_enabled":false}))
            }))
            .route("/api/v1/public/csrf-token", axum::routing::get(|| async {
                Json(serde_json::json!({"csrf_token":"disposable-browser-fixture"}))
            }))
            .nest("/api/v1/public", public_router());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    println!(
        "MCBROWSER_ACCEPTANCE_READY {}",
        listener.local_addr().unwrap()
    );
    std::io::Write::flush(&mut std::io::stdout()).unwrap();
    axum::serve(listener, application).await.unwrap();
}

#[tokio::test]
async fn real_http_upload_survives_process_crash() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use base64::Engine;
    let fixture = HttpFixture::new();
    {
        let connection = af_db::get_conn().unwrap();
        connection
            .execute(
                "UPDATE user_quotas SET quota_bytes = 67108864 WHERE user_id = 1",
                [],
            )
            .unwrap();
        events::ensure_events_tables(&connection).unwrap();
        connection.execute(
            "INSERT INTO mcbrowser_event_settings (id, queue_enabled, updated_at) VALUES (1, 1, '2026-11-02T00:00:00Z') ON CONFLICT(id) DO UPDATE SET queue_enabled = 1",
            [],
        ).unwrap();
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let payload: Vec<u8> = (0..2 * 1024 * 1024)
        .map(|index| (index % 251) as u8)
        .collect();
    let committed = 512 * 1024;
    let interrupted_prefix = 64 * 1024;
    let mut server = TransportServer::start(&fixture.directory).await;
    let metadata = format!(
        "path {},fingerprint {}",
        base64::engine::general_purpose::STANDARD.encode("recovered.bin"),
        base64::engine::general_purpose::STANDARD.encode("real-http-recovery")
    );
    let created = client
        .post(format!("{}/api/v1/auth/mcbrowser/uploads", server.origin))
        .header("tus-resumable", "1.0.0")
        .header("upload-length", payload.len())
        .header("upload-metadata", metadata)
        .send()
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let location = created.headers()["location"].to_str().unwrap().to_string();
    let initial = client
        .patch(format!("{}{location}", server.origin))
        .header("tus-resumable", "1.0.0")
        .header("content-type", "application/offset+octet-stream")
        .header("upload-offset", "0")
        .body(payload[..committed].to_vec())
        .send()
        .await
        .unwrap();
    assert_eq!(initial.status(), StatusCode::NO_CONTENT);
    assert_eq!(initial.headers()["upload-offset"], committed.to_string());
    assert!(!fixture.user_root().join("recovered.bin").exists());
    let mut socket = tokio::net::TcpStream::connect(server.origin.trim_start_matches("http://"))
        .await
        .unwrap();
    let headers = format!("PATCH {location} HTTP/1.1\r\nHost: localhost\r\nTus-Resumable: 1.0.0\r\nContent-Type: application/offset+octet-stream\r\nUpload-Offset: {committed}\r\nContent-Length: 1048576\r\nX-Acceptance-Interrupt: true\r\n\r\n");
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket
        .write_all(&payload[committed..committed + interrupted_prefix])
        .await
        .unwrap();
    server
        .wait_for_marker("MCBROWSER_ACCEPTANCE_BODY_PROGRESS")
        .await;
    let parallel = client
        .post(format!("{}/api/v1/auth/mcbrowser/uploads", server.origin))
        .header("tus-resumable", "1.0.0")
        .header("upload-length", "3")
        .header("upload-metadata", "path cGFyYWxsZWwudHh0")
        .send()
        .await
        .unwrap();
    assert_eq!(parallel.status(), StatusCode::CREATED);
    let parallel_location = parallel.headers()["location"].to_str().unwrap();
    let parallel = client
        .patch(format!("{}{parallel_location}", server.origin))
        .header("tus-resumable", "1.0.0")
        .header("content-type", "application/offset+octet-stream")
        .header("upload-offset", "0")
        .body("xyz")
        .send()
        .await
        .unwrap();
    assert_eq!(parallel.status(), StatusCode::NO_CONTENT);
    server.crash().await;
    drop(socket);
    let (stored_offset, staging): (usize, String) = af_db::get_conn().unwrap().query_row(
        "SELECT offset_bytes, staging_rel_path FROM mcbrowser_uploads WHERE target_path = 'recovered.bin'",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(stored_offset, committed);
    let staged = fs::metadata(
        fixture
            .directory
            .join("files/.af-upload-staging")
            .join(staging),
    )
    .unwrap()
    .len() as usize;
    assert!((committed..=committed + interrupted_prefix).contains(&staged));
    let mut server = TransportServer::start(&fixture.directory).await;
    let discovery = client
        .get(format!("{}/api/v1/auth/mcbrowser/uploads", server.origin))
        .header("tus-resumable", "1.0.0")
        .query(&[
            ("path", "recovered.bin"),
            ("length", "2097152"),
            ("fingerprint", "real-http-recovery"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(discovery.status(), StatusCode::OK);
    let discovery: uploads::DiscoverUploadsResponse = discovery.json().await.unwrap();
    assert_eq!(discovery.uploads.len(), 1);
    assert_eq!(
        discovery.uploads[0].id,
        location.rsplit('/').next().unwrap()
    );
    assert_eq!(discovery.uploads[0].offset, committed as u64);
    let unpublished = client
        .get(format!(
            "{}/api/v1/auth/mcbrowser/download?path=recovered.bin",
            server.origin
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(unpublished.status(), StatusCode::NOT_FOUND);
    let resumed = client
        .head(format!("{}{location}", server.origin))
        .header("tus-resumable", "1.0.0")
        .send()
        .await
        .unwrap();
    assert_eq!(resumed.status(), StatusCode::OK);
    let offset: usize = resumed.headers()["upload-offset"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(offset, committed);
    assert_eq!(
        fs::metadata(
            fixture
                .directory
                .join("files/.af-upload-staging/user-1")
                .join(format!("{}.part", location.rsplit('/').next().unwrap()),),
        )
        .unwrap()
        .len(),
        committed as u64
    );
    assert!(!fixture.user_root().join("recovered.bin").exists());
    let mut socket = tokio::net::TcpStream::connect(server.origin.trim_start_matches("http://"))
        .await
        .unwrap();
    let remaining = payload.len() - offset;
    let headers = format!("PATCH {location} HTTP/1.1\r\nHost: localhost\r\nTus-Resumable: 1.0.0\r\nContent-Type: application/offset+octet-stream\r\nUpload-Offset: {offset}\r\nContent-Length: {remaining}\r\nX-Acceptance-Publication: true\r\n\r\n");
    socket.write_all(headers.as_bytes()).await.unwrap();
    socket.write_all(&payload[offset..]).await.unwrap();
    assert_eq!(
        server
            .wait_for_marker("MCBROWSER_ACCEPTANCE_PUBLICATION ")
            .await,
        "204"
    );
    server.crash().await;
    drop(socket);
    let mut server = TransportServer::start(&fixture.directory).await;
    for _attempt in 0..2 {
        let response = client
            .head(format!("{}{location}", server.origin))
            .header("tus-resumable", "1.0.0")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["upload-offset"],
            payload.len().to_string()
        );
    }
    let downloaded = client
        .get(format!(
            "{}/api/v1/auth/mcbrowser/download?path=recovered.bin",
            server.origin
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(downloaded.status(), StatusCode::OK);
    assert_eq!(
        downloaded.bytes().await.unwrap().as_ref(),
        payload.as_slice()
    );
    let ranged = client
        .get(format!(
            "{}/api/v1/auth/mcbrowser/download?path=recovered.bin",
            server.origin
        ))
        .header("range", "bytes=65530-65545")
        .send()
        .await
        .unwrap();
    assert_eq!(ranged.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        ranged.bytes().await.unwrap().as_ref(),
        &payload[65530..=65545]
    );
    assert_eq!(fixture.used_bytes(), payload.len() as u64 + 3);
    let connection = af_db::get_conn().unwrap();
    let completed_events: i64 = connection.query_row(
        "SELECT COUNT(*) FROM mcbrowser_audit_events WHERE relative_path = 'recovered.bin' AND status = 'completed'",
        [], |row| row.get(0),
    ).unwrap();
    let queued_events: i64 = connection.query_row(
        "SELECT COUNT(*) FROM mcbrowser_event_queue WHERE event_id IN (SELECT event_id FROM mcbrowser_audit_events WHERE relative_path = 'recovered.bin')",
        [], |row| row.get(0),
    ).unwrap();
    assert_eq!((completed_events, queued_events), (1, 1));
    drop(connection);
    server.crash().await;
}

struct HttpFixture {
    directory: PathBuf,
    previous_database: Option<std::ffi::OsString>,
    previous_root: Option<std::ffi::OsString>,
}

impl HttpFixture {
    fn new() -> Self {
        let directory =
            std::env::temp_dir().join(format!("af-mcbrowser-http-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&directory).unwrap();
        let fixture = Self {
            directory,
            previous_database: env::var_os("DB_PATH"),
            previous_root: env::var_os("AF_MCBROWSER_ROOT"),
        };
        env::set_var("DB_PATH", fixture.directory.join("test.sqlite"));
        env::set_var("AF_MCBROWSER_ROOT", fixture.directory.join("files"));
        af_db::init_db().unwrap();
        let connection = af_db::get_conn().unwrap();
        connection
            .execute_batch(
                "INSERT INTO users (id, username, role) VALUES (1, 'alice', 'user');
             INSERT INTO user_quotas (user_id, username, quota_bytes, used_bytes, status)
             VALUES (1, 'alice', 1024, 0, 'active');",
            )
            .unwrap();
        fixture
    }

    fn router(&self) -> Router {
        router().layer(Extension(AuthUser {
            user_id: 1,
            username: "alice".to_string(),
            role: "user".to_string(),
            jti: "http-fixture".to_string(),
            plugin_id: None,
            plugin_scopes: Vec::new(),
        }))
    }

    fn used_bytes(&self) -> u64 {
        af_db::get_conn()
            .unwrap()
            .query_row(
                "SELECT used_bytes FROM user_quotas WHERE user_id = 1",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn user_root(&self) -> PathBuf {
        self.directory.join("files/user-1")
    }
}

impl Drop for HttpFixture {
    fn drop(&mut self) {
        for (key, previous) in [
            ("DB_PATH", &self.previous_database),
            ("AF_MCBROWSER_ROOT", &self.previous_root),
        ] {
            match previous {
                Some(value) => env::set_var(key, value),
                None => env::remove_var(key),
            }
        }
        let _ = fs::remove_dir_all(&self.directory);
    }
}

async fn request_json(
    router: Router,
    method: &str,
    endpoint: &str,
    body: serde_json::Value,
) -> Response {
    tokio::time::timeout(
        Duration::from_secs(5),
        router.oneshot(
            Request::builder()
                .method(method)
                .uri(endpoint)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        ),
    )
    .await
    .expect("mounted request must not stall on nested SQLite checkout")
    .unwrap()
}

#[tokio::test]
async fn host_filesystem_listing_rejects_nonadmins_before_disclosing_service_backup_metadata() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use std::os::unix::fs::{symlink, PermissionsExt};

    let fixture = HttpFixture::new();
    struct AllowedFsRootsGuard(Option<std::ffi::OsString>);
    impl Drop for AllowedFsRootsGuard {
        fn drop(&mut self) {
            match &self.0 {
                Some(value) => env::set_var("AF_ALLOWED_FS_ROOTS", value),
                None => env::remove_var("AF_ALLOWED_FS_ROOTS"),
            }
        }
    }
    let _allowed_fs_roots_guard = AllowedFsRootsGuard(env::var_os("AF_ALLOWED_FS_ROOTS"));
    env::set_var("AF_ALLOWED_FS_ROOTS", &fixture.directory);
    let service_directory = fixture.directory.join("streaming-backup-private");
    fs::create_dir(&service_directory).unwrap();
    fs::set_permissions(&service_directory, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        service_directory.join("before-migration.sqlite"),
        b"private backup",
    )
    .unwrap();
    let alias = fixture.directory.join("backup-alias");
    symlink(&service_directory, &alias).unwrap();
    let headers = HeaderMap::new();
    let (user_token, _) = crate::auth::create_standard_jwt(1, &headers).unwrap();
    {
        let connection = af_db::get_conn().unwrap();
        connection
            .execute(
                "INSERT INTO users (id, username, role) VALUES (2, 'admin', 'admin')",
                [],
            )
            .unwrap();
    }
    let (admin_token, _) = crate::auth::create_standard_jwt(2, &headers).unwrap();
    for prefix in ["/api/v1/auth/fs", "/api/auth/fs", "/api/v1/fs", "/api/fs"] {
        for path in [
            &fixture.directory,
            &service_directory,
            &alias,
            &fixture.directory.join("absent-private-directory"),
        ] {
            let endpoint = format!(
                "{prefix}?path={}",
                urlencoding::encode(&path.to_string_lossy())
            );
            let anonymous = crate::routes::build_router()
                .oneshot(
                    Request::builder()
                        .uri(&endpoint)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
            let rejected = crate::routes::build_router()
                .oneshot(
                    Request::builder()
                        .uri(&endpoint)
                        .header("authorization", format!("Bearer {user_token}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(rejected.status(), StatusCode::FORBIDDEN, "{endpoint}");
            let body = rejected.into_body().collect().await.unwrap().to_bytes();
            let body = std::str::from_utf8(&body).unwrap();
            assert!(!body.contains("streaming-backup"));
            assert!(!body.contains("before-migration.sqlite"));
            assert!(!body.contains("backup-alias"));
            assert!(!body.contains("entries"));
        }
        let endpoint = format!(
            "{prefix}?path={}",
            urlencoding::encode(&fixture.directory.to_string_lossy())
        );
        let allowed = crate::routes::build_router()
            .oneshot(
                Request::builder()
                    .uri(endpoint)
                    .header("authorization", format!("Bearer {admin_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
    }
    af_db::get_conn().unwrap().execute(
        "INSERT INTO user_quotas (user_id, username, quota_bytes, used_bytes, status) VALUES (2, 'admin', 0, 0, 'suspended')", [],
    ).unwrap();
    let rejected = crate::routes::build_router()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/auth/fs?path={}",
                    urlencoding::encode(&fixture.directory.to_string_lossy())
                ))
                .header("authorization", format!("Bearer {admin_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
    let scoped = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/entries",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(scoped.status(), StatusCode::OK);
    assert_eq!(
        fs::read(service_directory.join("before-migration.sqlite")).unwrap(),
        b"private backup"
    );
}

#[tokio::test]
async fn account_deletion_serializes_cleanup_through_configured_storage_alias_and_revokes_access() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let fixture = HttpFixture::new();
    let storage_alias = fixture.directory.join("storage-alias");
    std::os::unix::fs::symlink(&fixture.directory, &storage_alias).unwrap();
    env::set_var("AF_MCBROWSER_ROOT", storage_alias.join("files"));
    let created = request_json(
        fixture.router(),
        "POST",
        "/mcbrowser/file",
        serde_json::json!({"path":"retained.txt","content":"retained"}),
    )
    .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let shared = request_json(
        fixture.router(),
        "POST",
        "/mcbrowser/shares",
        serde_json::json!({"path":"retained.txt","allow_download":true}),
    )
    .await;
    assert_eq!(shared.status(), StatusCode::CREATED);
    let shared: serde_json::Value =
        serde_json::from_slice(&shared.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let share_url = shared["share"]["url"].as_str().unwrap();
    let share_token = share_url.strip_prefix("/share?token=").unwrap();
    let upload = fixture
        .router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/mcbrowser/uploads")
                .header("tus-resumable", "1.0.0")
                .header("upload-length", "12")
                .header("upload-metadata", "path cGVuZGluZy50eHQ=")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(upload.status(), StatusCode::CREATED);
    let upload_location = upload.headers()["location"].to_str().unwrap().to_owned();
    let staging_directory = fixture.directory.join("files/.af-upload-staging/user-1");
    let staging_files: Vec<_> = fs::read_dir(&staging_directory)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert!(!staging_files.is_empty());
    {
        let connection = af_db::get_conn().unwrap();
        connection
            .execute(
                "INSERT INTO users (id, username, role) VALUES (2, 'admin', 'admin')",
                [],
            )
            .unwrap();
    }
    let headers = HeaderMap::new();
    let (owner_token, _) = crate::auth::create_standard_jwt(1, &headers).unwrap();
    let (admin_token, _) = crate::auth::create_standard_jwt(2, &headers).unwrap();
    let mutation_guard = user_mutation_stripe(1).lock_owned().await;
    let deletion = crate::routes::build_router().oneshot(
        Request::builder()
            .method("DELETE")
            .uri("/api/v1/admin/users/1")
            .header("authorization", format!("Bearer {admin_token}"))
            .body(Body::empty())
            .unwrap(),
    );
    tokio::pin!(deletion);
    assert!(futures::poll!(&mut deletion).is_pending());
    assert_eq!(
        fs::read(fixture.user_root().join("retained.txt")).unwrap(),
        b"retained"
    );
    drop(mutation_guard);
    let deleted = tokio::time::timeout(Duration::from_secs(5), deletion)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(!fixture.user_root().exists());
    assert!(!staging_directory.exists());
    {
        let connection = af_db::get_conn().unwrap();
        for query in [
            "SELECT COUNT(*) FROM users WHERE id = 1",
            "SELECT COUNT(*) FROM user_quotas WHERE user_id = 1",
            "SELECT COUNT(*) FROM active_sessions WHERE user_id = 1",
            "SELECT COUNT(*) FROM mcbrowser_uploads WHERE user_id = 1",
            "SELECT COUNT(*) FROM mcbrowser_shares WHERE owner_user_id = 1",
        ] {
            assert_eq!(
                connection
                    .query_row(query, [], |row| row.get::<_, i64>(0))
                    .unwrap(),
                0,
                "{query}"
            );
        }
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM users WHERE id = 2", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
    let rejected = crate::routes::build_router()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/mcbrowser/entries")
                .header("authorization", format!("Bearer {owner_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    let public = shares::public_router()
        .oneshot(
            Request::builder()
                .uri(format!("/mcbrowser/shares/{share_token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(public.status(), StatusCode::NOT_FOUND);
    let upload = fixture
        .router()
        .oneshot(
            Request::builder()
                .method("HEAD")
                .uri(
                    upload_location
                        .strip_prefix("/api/v1/auth")
                        .unwrap_or(&upload_location),
                )
                .header("tus-resumable", "1.0.0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(!upload.status().is_success());
}

#[tokio::test]
async fn internal_symlink_http_reads_check_alias_and_target_and_leaf_mutations_preserve_targets() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use std::os::unix::fs::symlink;

    let fixture = HttpFixture::new();
    let initial = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/entries",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(initial.status(), StatusCode::OK);
    fs::create_dir(fixture.user_root().join("docs")).unwrap();
    fs::write(fixture.user_root().join("docs/public.txt"), "hello").unwrap();
    fs::write(fixture.user_root().join("docs/hidden.txt"), "hide").unwrap();
    fs::write(fixture.user_root().join("secret.txt"), "secret").unwrap();
    let outside = fixture.directory.join("outside.txt");
    fs::write(&outside, "outside").unwrap();
    symlink("docs", fixture.user_root().join("folder-link")).unwrap();
    symlink(
        "../secret-public.txt",
        fixture.user_root().join("docs/secret-link"),
    )
    .unwrap();
    fs::write(fixture.user_root().join("secret-public.txt"), "public").unwrap();
    symlink("docs/public.txt", fixture.user_root().join("file-link.txt")).unwrap();
    symlink("secret.txt", fixture.user_root().join("denied-link.txt")).unwrap();
    symlink(
        "docs/public.txt",
        fixture.user_root().join("blocked-alias.txt"),
    )
    .unwrap();
    symlink(&outside, fixture.user_root().join("external-link")).unwrap();
    symlink("missing.txt", fixture.user_root().join("broken-link")).unwrap();
    symlink("loop", fixture.user_root().join("loop")).unwrap();
    {
        let connection = af_db::get_conn().unwrap();
        connection
            .execute("INSERT INTO mcbrowser_policies (user_id) VALUES (1)", [])
            .unwrap();
        connection
            .execute(
                "UPDATE user_quotas SET used_bytes = 15 WHERE user_id = 1",
                [],
            )
            .unwrap();
        for (order, path) in [
            (0, "secret.txt"),
            (1, "docs/hidden.txt"),
            (2, "blocked-alias.txt"),
            (3, "docs/secret-link"),
        ] {
            connection.execute("INSERT INTO mcbrowser_policy_rules (user_id, rule_order, path, allow) VALUES (1, ?1, ?2, 0)", params![order, path]).unwrap();
        }
    }
    let response = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/entries",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let entries = payload["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .find(|entry| entry["name"] == "folder-link")
            .unwrap()["target_kind"],
        "directory"
    );
    assert_eq!(
        entries
            .iter()
            .find(|entry| entry["name"] == "file-link.txt")
            .unwrap()["target_kind"],
        "file"
    );
    for name in ["denied-link.txt", "external-link", "broken-link", "loop"] {
        assert!(entries
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap()
            .get("target_kind")
            .is_none());
    }
    assert!(!entries
        .iter()
        .any(|entry| entry["name"] == "blocked-alias.txt"));
    let response = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/entries?path=folder-link",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(payload["entries"].as_array().unwrap().len(), 1);
    assert_eq!(payload["entries"][0]["path"], "folder-link/public.txt");
    let response = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/preview?path=folder-link/public.txt",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let payload: serde_json::Value =
        serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(payload["content"], "hello");
    let response = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/download?path=file-link.txt",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        &response.into_body().collect().await.unwrap().to_bytes()[..],
        b"hello"
    );
    for path in [
        "denied-link.txt",
        "blocked-alias.txt",
        "folder-link/hidden.txt",
        "folder-link/secret-link",
    ] {
        for endpoint in ["preview", "download"] {
            let response = request_json(
                fixture.router(),
                "GET",
                &format!("/mcbrowser/{endpoint}?path={path}"),
                serde_json::Value::Null,
            )
            .await;
            assert_eq!(
                response.status(),
                StatusCode::FORBIDDEN,
                "{endpoint}: {path}"
            );
        }
    }
    for path in ["external-link", "broken-link", "loop"] {
        let response = request_json(
            fixture.router(),
            "GET",
            &format!("/mcbrowser/download?path={path}"),
            serde_json::Value::Null,
        )
        .await;
        assert!(!response.status().is_success());
    }
    let response = request_json(
        fixture.router(),
        "POST",
        "/mcbrowser/rename",
        serde_json::json!({"from":"external-link","to":"renamed-link"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        fs::symlink_metadata(fixture.user_root().join("renamed-link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    for path in ["renamed-link", "broken-link"] {
        let response = request_json(
            fixture.router(),
            "DELETE",
            &format!("/mcbrowser/entry?path={path}"),
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(fs::read(&outside).unwrap(), b"outside");
    assert_eq!(
        fs::read(fixture.user_root().join("docs/public.txt")).unwrap(),
        b"hello"
    );
    assert_eq!(fixture.used_bytes(), 15);
    fs::create_dir(fixture.user_root().join("public-dir")).unwrap();
    symlink(
        "../public-dir",
        fixture.user_root().join("docs/directory-hop"),
    )
    .unwrap();
    symlink(
        "../secret-public.txt",
        fixture.user_root().join("docs/escape-hop"),
    )
    .unwrap();
    {
        let connection = af_db::get_conn().unwrap();
        connection.execute("INSERT INTO mcbrowser_policy_rules (user_id, rule_order, path, allow) VALUES (1, 10, 'docs', 0), (1, 11, 'docs/public.txt', 1)", []).unwrap();
    }
    for (endpoint, path, expected) in [
        ("preview", "folder-link/escape-hop", StatusCode::FORBIDDEN),
        ("download", "folder-link/escape-hop", StatusCode::FORBIDDEN),
        (
            "entries",
            "folder-link/directory-hop",
            StatusCode::FORBIDDEN,
        ),
        ("preview", "folder-link/public.txt", StatusCode::OK),
        ("entries", "folder-link", StatusCode::OK),
    ] {
        let response = request_json(
            fixture.router(),
            "GET",
            &format!("/mcbrowser/{endpoint}?path={path}"),
            serde_json::Value::Null,
        )
        .await;
        assert_eq!(response.status(), expected, "{endpoint}: {path}");
    }
    af_db::get_conn()
        .unwrap()
        .execute(
            "DELETE FROM mcbrowser_policy_rules WHERE user_id = 1 AND rule_order >= 10",
            [],
        )
        .unwrap();
    symlink(
        "../secret.txt",
        fixture.user_root().join("docs/scope-escape"),
    )
    .unwrap();
    symlink("public.txt", fixture.user_root().join("docs/internal.txt")).unwrap();
    af_db::get_conn()
        .unwrap()
        .execute(
            "UPDATE mcbrowser_policies SET scope = 'docs' WHERE user_id = 1",
            [],
        )
        .unwrap();
    let response = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/download?path=internal.txt",
        serde_json::Value::Null,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        &response.into_body().collect().await.unwrap().to_bytes()[..],
        b"hello"
    );
    let response = request_json(
        fixture.router(),
        "GET",
        "/mcbrowser/download?path=scope-escape",
        serde_json::Value::Null,
    )
    .await;
    assert!(!response.status().is_success());
}
