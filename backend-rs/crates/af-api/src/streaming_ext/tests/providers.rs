#![allow(clippy::type_complexity)]

use super::init_isolated_streaming_db;
use crate::auth::AuthUser;
use crate::streaming_ext::dashboard::cached_provider_telemetry;
use crate::streaming_ext::monitor::record_live_sessions_snapshot_for_source;
use crate::streaming_ext::{
    build_streaming_dashboard, fetch_plex_live_sessions, get_stored_emby_config_fail_closed,
    get_streaming_artwork, query_streaming_analytics, save_emby_server_configuration,
    save_plex_server_configuration, sync_jellyfin_watch_history, test_jellyfin_connection,
    test_streaming_server,
};
use af_models::api_streaming::TestStreamingServerRequest;
use axum::extract::{Extension, Path, Query};
use axum::http::StatusCode;
use axum::response::Json;
use rusqlite::params;
use std::collections::HashMap;

#[tokio::test]
async fn test_streaming_pinned_cached_degraded_telemetry_and_artwork_denial() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let path = init_isolated_streaming_db("pinned_degraded");
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    let router = axum::Router::new()
        .route(
            "/System/Info",
            axum::routing::get(move || {
                let observed = observed.clone();
                async move {
                    observed.fetch_add(1, Ordering::SeqCst);
                    Json(serde_json::json!({"Id":"saved","ServerName":"Synthetic"}))
                }
            }),
        )
        .route(
            "/Items/Counts",
            axum::routing::get(|| async { Json(serde_json::json!({})) }),
        )
        .route(
            "/Sessions",
            axum::routing::get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    af_db::get_conn()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO streaming_servers(provider,name,url,api_key,server_id,enabled) VALUES('jellyfin','Synthetic',?1,'fixture-key','saved',1)",
            [&url],
        )
        .unwrap();
    assert!(cached_provider_telemetry("jellyfin").await.is_err());
    assert!(cached_provider_telemetry("jellyfin").await.is_err());
    assert_eq!(count.load(Ordering::SeqCst), 1);
    af_db::get_conn()
        .unwrap()
        .execute(
            "UPDATE streaming_servers SET server_id='original' WHERE provider='jellyfin'",
            [],
        )
        .unwrap();
    assert!(test_jellyfin_connection(&url, "fixture-key").await.is_err());
    assert_eq!(
        af_db::get_conn()
            .unwrap()
            .query_row(
                "SELECT server_id FROM streaming_servers WHERE provider='jellyfin'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "original"
    );
    let viewer = AuthUser {
        user_id: 1,
        username: "viewer".into(),
        role: "user".into(),
        jti: "fixture".into(),
        plugin_id: None,
        plugin_scopes: vec![],
    };
    let response = get_streaming_artwork(
        Extension(viewer),
        Path("unknown-item".into()),
        Query(HashMap::from([("provider".into(), "jellyfin".into())])),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(count.load(Ordering::SeqCst), 2);
    server.abort();
    let _ = server.await;
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// Opening the Streaming page once froze the whole server: the dashboard kept the
/// only writer connection while it waited for the media server, and its posters
/// waited for that connection on every server thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_media_server_does_not_hold_up_unrelated_requests() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use std::time::{Duration, Instant};
    let path = init_isolated_streaming_db("slow_media_server");
    let counts_requested = std::sync::Arc::new(tokio::sync::Notify::new());
    let requested = counts_requested.clone();
    let identity = || async { Json(serde_json::json!({"Id":"saved","ServerName":"Synthetic"})) };
    let router = axum::Router::new()
        .route("/System/Info", axum::routing::get(identity))
        .route("/System/Info/Public", axum::routing::get(identity))
        .route(
            "/Items/Counts",
            axum::routing::get(move || async move {
                requested.notify_one();
                tokio::time::sleep(Duration::from_millis(500)).await;
                Json(serde_json::json!({}))
            }),
        )
        .route(
            "/Sessions",
            axum::routing::get(|| async { Json(serde_json::json!([])) }),
        )
        .route(
            "/Items/:id/Images/Primary",
            axum::routing::get(|| async { ([("content-type", "image/png")], "poster") }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    af_db::get_conn()
        .unwrap()
        .execute(
            "INSERT OR REPLACE INTO streaming_servers(provider,name,url,api_key,server_id,enabled) VALUES('jellyfin','Synthetic',?1,'fixture-key','saved',1)",
            [&url],
        )
        .unwrap();
    let admin = AuthUser {
        user_id: 1,
        username: "admin".into(),
        role: "admin".into(),
        jti: "fixture".into(),
        plugin_id: None,
        plugin_scopes: vec![],
    };

    let dashboard = tokio::spawn(cached_provider_telemetry("jellyfin"));
    counts_requested.notified().await;
    let posters: Vec<_> = (0..8)
        .map(|item| {
            tokio::spawn(get_streaming_artwork(
                Extension(admin.clone()),
                Path(format!("item-{item}")),
                Query(HashMap::new()),
            ))
        })
        .collect();
    let mut slowest = Duration::ZERO;
    while !dashboard.is_finished() || posters.iter().any(|poster| !poster.is_finished()) {
        let asked = Instant::now();
        tokio::spawn(async {}).await.unwrap();
        slowest = slowest.max(asked.elapsed());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    assert!(
        slowest < Duration::from_secs(1),
        "an unrelated request waited {slowest:?}"
    );
    assert!(dashboard.await.unwrap().is_ok());
    for poster in posters {
        assert_eq!(poster.await.unwrap().status(), StatusCode::OK);
    }
    server.abort();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[tokio::test]
async fn test_watch_history_sync_does_not_fabricate_metadata_bytes_or_now_timestamps() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let db_path = init_isolated_streaming_db("sync_truth");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock jellyfin");
    let addr = listener.local_addr().unwrap();

    let server_handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req_str = String::from_utf8_lossy(&buf[..n]);
                let first_line = req_str.lines().next().unwrap_or("");

                let body = if first_line.contains("GET /System/Info/Public") {
                    serde_json::json!({"Id":"mock-summary-server"}).to_string()
                } else if first_line.contains("GET /Users ") || first_line.contains("GET /Users?") {
                    serde_json::json!([
                        { "Id": "user-1", "Name": "diana" }
                    ])
                    .to_string()
                } else if first_line.contains("Filters=IsPlayed") {
                    serde_json::json!({
                        "TotalRecordCount": 2,
                        "Items": [
                            {
                                "Id": "item-known",
                                "Name": "Arrival",
                                "Type": "Movie",
                                "ProductionYear": 2016,
                                "RunTimeTicks": 69_600_000_000i64,
                                "Container": "mkv",
                                "Bitrate": 16_000_000i64,
                                "Width": 3840,
                                "Height": 2160,
                                "MediaStreams": [
                                    { "Type": "Video", "Codec": "hevc", "Width": 3840, "Height": 2160, "BitRate": 15_000_000 },
                                    { "Type": "Audio", "Codec": "dts", "Channels": 6, "BitRate": 1_000_000 }
                                ],
                                "UserData": {
                                    "Played": true,
                                    "PlaybackPositionTicks": 0,
                                    "PlayedPercentage": 100.0,
                                    "LastPlayedDate": "2026-10-15T18:30:00Z"
                                }
                            },
                            {
                                "Id": "item-unknown-meta",
                                "Name": "Mystery Track",
                                "Type": "Audio",
                                "RunTimeTicks": 0,
                                "Container": "",
                                "Bitrate": 0,
                                "Width": 0,
                                "Height": 0,
                                "MediaStreams": [],
                                "UserData": {
                                    "Played": true,
                                    "PlaybackPositionTicks": 0,
                                    "PlayedPercentage": 0.0,
                                    "LastPlayedDate": ""
                                }
                            }
                        ]
                    })
                    .to_string()
                } else {
                    serde_json::json!({
                        "TotalRecordCount": 0,
                        "Items": []
                    })
                    .to_string()
                };

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });

    {
        let conn = af_db::get_conn().expect("db conn");
        let enc_key = af_db::encrypt_key("test-sync-api-key-9999").unwrap_or_default();
        conn.execute(
            "INSERT OR REPLACE INTO streaming_servers (provider, name, url, api_key, enabled) VALUES ('jellyfin', 'Mock Jellyfin', ?1, ?2, 1)",
            params![format!("http://{}", addr), enc_key],
        )
        .unwrap();
    }

    let outcome = sync_jellyfin_watch_history()
        .await
        .expect("sync watch history");
    assert_eq!(outcome.imported, 2);
    assert!(outcome.complete);
    assert!(!outcome.has_more);
    assert_eq!(outcome.remaining_sources, 0);
    assert_eq!(outcome.next_offset, None);

    let conn = af_db::get_conn().expect("db conn");
    let (
        client1,
        device1,
        ip1,
        method1,
        v_codec1,
        v_res1,
        a_codec1,
        a_ch1,
        br1,
        dur1,
        watched1,
        bytes1,
        started1,
    ): (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        i32,
        i64,
        i64,
        i64,
        i64,
        String,
    ) = conn
        .query_row(
            r#"
            SELECT client_name, device_name, ip_address, play_method,
                   video_codec, video_resolution, audio_codec, audio_channels,
                   bitrate_bps, duration_secs, watched_secs, data_used_bytes, started_at
            FROM streaming_history
            WHERE provenance = 'item_summary' AND user_id = 'user-1' AND item_id = 'item-known'
            "#,
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                ))
            },
        )
        .expect("known item row");

    // Known source metadata is retained, while unmeasured playback fields remain empty/zero
    assert_eq!(client1, "");
    assert_eq!(device1, "");
    assert_eq!(ip1, "");
    assert_eq!(method1, "");
    assert_eq!(v_codec1, "HEVC");
    assert_eq!(v_res1, "4K UHD");
    assert_eq!(a_codec1, "DTS");
    assert_eq!(a_ch1, 6);
    assert_eq!(br1, 16_000_000);
    assert_eq!(dur1, 6960);
    assert_eq!(watched1, 6960);
    assert_eq!(bytes1, 0);
    assert_eq!(started1, "2026-10-15 18:30:00");

    let (
        client2,
        device2,
        ip2,
        method2,
        v_codec2,
        v_res2,
        a_codec2,
        a_ch2,
        br2,
        dur2,
        watched2,
        bytes2,
        started2,
    ): (
        String,
        String,
        String,
        String,
        String,
        String,
        String,
        i32,
        i64,
        i64,
        i64,
        i64,
        String,
    ) = conn
        .query_row(
            r#"
            SELECT client_name, device_name, ip_address, play_method,
                   video_codec, video_resolution, audio_codec, audio_channels,
                   bitrate_bps, duration_secs, watched_secs, data_used_bytes, started_at
            FROM streaming_history
            WHERE provenance = 'item_summary' AND user_id = 'user-1' AND item_id = 'item-unknown-meta'
            "#,
            [],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                    r.get(10)?,
                    r.get(11)?,
                    r.get(12)?,
                ))
            },
        )
        .expect("unknown meta item row");

    // Missing source metadata and missing LastPlayedDate must NOT fabricate 2700s, 8Mbps, HEVC/EAC3/1080p, or today's timestamp
    assert_eq!(client2, "");
    assert_eq!(device2, "");
    assert_eq!(ip2, "");
    assert_eq!(method2, "");
    assert_eq!(v_codec2, "");
    assert_eq!(v_res2, "");
    assert_eq!(a_codec2, "");
    assert_eq!(a_ch2, 0);
    assert_eq!(br2, 0);
    assert_eq!(dur2, 0);
    assert_eq!(watched2, 0);
    assert_eq!(bytes2, 0);
    assert_eq!(started2, "");

    drop(conn);

    // Verify 7-day window does NOT include the dateless imported row or the 2026-10-15 row
    let win7 = query_streaming_analytics(7, "all", "all", false, true, 0.0);
    assert_eq!(win7.total_plays, 0);

    // Item summaries remain raw evidence, not confirmed dashboard playback events.
    let all_time = query_streaming_analytics(0, "all", "all", false, true, 0.0);
    assert_eq!(all_time.window_days, 0);
    assert_eq!(all_time.total_plays, 0);
    assert_eq!(all_time.stream_types.direct_play_count, 0);
    assert_eq!(all_time.stream_types.direct_play_pct, 0.0);

    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE streaming_history SET timestamp_certainty = 'unrecorded' WHERE item_id = 'item-known'",
            [],
        )
        .unwrap();
    }
    assert_eq!(sync_jellyfin_watch_history().await.unwrap().imported, 1);
    {
        let conn = af_db::get_conn().unwrap();
        let certainty: String = conn
            .query_row(
                "SELECT timestamp_certainty FROM streaming_history WHERE item_id = 'item-known'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(certainty, "last_played");
        conn.execute(
            "UPDATE streaming_history SET provenance = 'legacy_unverified', item_name = 'Preserved legacy' WHERE item_id = 'item-known'",
            [],
        )
        .unwrap();
    }
    assert_eq!(sync_jellyfin_watch_history().await.unwrap().imported, 0);
    {
        let conn = af_db::get_conn().unwrap();
        let title: String = conn
            .query_row(
                "SELECT item_name FROM streaming_history WHERE item_id = 'item-known'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(title, "Preserved legacy");
        conn.execute(
            "UPDATE streaming_servers SET server_id = 'replacement-server' WHERE provider = 'jellyfin'",
            [],
        )
        .unwrap();
    }
    assert!(sync_jellyfin_watch_history().await.is_err());
    {
        let conn = af_db::get_conn().unwrap();
        let records: i64 = conn
            .query_row("SELECT COUNT(*) FROM streaming_history", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(records, 2);
        let records: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM streaming_history WHERE server_id = 'replacement-server' AND provenance = 'item_summary'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(records, 0);
    }
    server_handle.abort();

    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_emby_server_config_save_guards_and_identity_reset() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    let db_path = init_isolated_streaming_db("emby_config_guards");

    // 1. Invalid URL rejected
    let bad_url_resp = save_emby_server_configuration(
        "Emby",
        "ftp://emby.local:8096",
        "emby-secret-key-1111",
        true,
    )
    .unwrap_err();
    assert_eq!(bad_url_resp.status(), StatusCode::BAD_REQUEST);

    // 2. Masked key rejected when no existing stored config exists
    let masked_initial_resp =
        save_emby_server_configuration("Emby", "http://127.0.0.1:8096", "****1111", true)
            .unwrap_err();
    assert_eq!(masked_initial_resp.status(), StatusCode::BAD_REQUEST);

    // 3. Valid initial save succeeds and preserves coming_soon support_stage
    let clean_url = save_emby_server_configuration(
        "Primary Emby",
        "http://127.0.0.1:8096/",
        "emby-secret-key-1111",
        false,
    )
    .expect("valid initial emby save");
    assert_eq!(clean_url, "http://127.0.0.1:8096");
    let dash = build_streaming_dashboard("30d", "all", "all", true).await;
    let saved_srv = dash
        .servers
        .iter()
        .find(|s| s.provider == "emby")
        .expect("emby server in dashboard");
    assert_eq!(saved_srv.support_stage, "coming_soon");
    assert_eq!(saved_srv.url, "http://127.0.0.1:8096");
    assert_eq!(saved_srv.api_key_masked, "****1111");

    // Seed verified server identity on the stored Emby row
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE streaming_servers SET server_id = 'emby-srv-1', server_version = '4.8.8.0', last_connected_at = datetime('now') WHERE provider = 'emby'",
            [],
        )
        .unwrap();
    }

    // 4. Masked key on the exact same normalized URL preserves both API key and verified identity
    let same_url = save_emby_server_configuration(
        "Primary Emby Renamed",
        "http://127.0.0.1:8096",
        "****1111",
        false,
    )
    .expect("same url masked save");
    assert_eq!(same_url, "http://127.0.0.1:8096");
    {
        let conn = af_db::get_conn().unwrap();
        let (srv_id, srv_ver): (String, String) = conn
            .query_row(
                "SELECT COALESCE(server_id, ''), COALESCE(server_version, '') FROM streaming_servers WHERE provider = 'emby'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(srv_id, "emby-srv-1");
        assert_eq!(srv_ver, "4.8.8.0");
    }
    let cfg_same = get_stored_emby_config_fail_closed();
    assert_eq!(cfg_same.api_key, "emby-secret-key-1111");

    // 5. Changing URL with masked or empty key is rejected (prevents exfiltrating stored key to a new host)
    let url_change_masked_resp =
        save_emby_server_configuration("Second Emby", "http://127.0.0.1:8097", "****1111", false)
            .unwrap_err();
    assert_eq!(url_change_masked_resp.status(), StatusCode::BAD_REQUEST);

    // 6. Changing URL with a new explicit API key succeeds and clears server_id, server_version, and last_connected_at
    let changed_url = save_emby_server_configuration(
        "Second Emby",
        "http://127.0.0.1:8097/emby/",
        "emby-secret-key-2222",
        false,
    )
    .expect("url change with new key");
    assert_eq!(changed_url, "http://127.0.0.1:8097/emby");
    {
        let conn = af_db::get_conn().unwrap();
        let (url, srv_id, srv_ver, last_conn): (String, String, String, Option<String>) = conn
            .query_row(
                "SELECT url, COALESCE(server_id, ''), COALESCE(server_version, ''), last_connected_at FROM streaming_servers WHERE provider = 'emby'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap();
        assert_eq!(url, "http://127.0.0.1:8097/emby");
        assert_eq!(srv_id, "");
        assert_eq!(srv_ver, "");
        assert!(last_conn.is_none());
    }

    // 7. Undecryptable enc:v1: stored key fails closed and requires a fresh key even on same URL
    {
        let conn = af_db::get_conn().unwrap();
        conn.execute(
            "UPDATE streaming_servers SET api_key = 'enc:v1:corrupted-ciphertext' WHERE provider = 'emby'",
            [],
        )
        .unwrap();
    }
    let cfg_corrupt = get_stored_emby_config_fail_closed();
    assert_eq!(cfg_corrupt.api_key, "");
    let masked_on_corrupt_resp = save_emby_server_configuration(
        "Second Emby",
        "http://127.0.0.1:8097/emby",
        "****2222",
        false,
    )
    .unwrap_err();
    assert_eq!(masked_on_corrupt_resp.status(), StatusCode::BAD_REQUEST);

    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_plex_live_telemetry_canonical_history_and_server_probe() {
    if crate::plugins::tests::run_plugin_test_in_subprocess() {
        return;
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let db_path = init_isolated_streaming_db("plex_live_telemetry");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let has_valid_token = req
                    .lines()
                    .any(|l| l.eq_ignore_ascii_case("x-plex-token: plex-secret-7788"));

                let (status, ct, body) = if first_line.starts_with("GET /identity ") {
                    (
                        "200 OK",
                        "application/json",
                        r#"{"MediaContainer":{"machineIdentifier":"plex-machine-001","version":"1.41.3.9314"}}"#
                            .as_bytes()
                            .to_vec(),
                    )
                } else if !has_valid_token {
                    (
                        "401 Unauthorized",
                        "application/json",
                        br#"{"error":"unauthorized"}"#.to_vec(),
                    )
                } else if first_line.starts_with("GET /library/sections ") {
                    (
                        "200 OK",
                        "application/json",
                        r#"{"MediaContainer":{"title1":"Nexus Plex","Directory":[{"key":"1","type":"movie","totalSize":412},{"key":"2","type":"show","totalSize":85},{"key":"3","type":"artist","totalSize":1200}]}}"#
                            .as_bytes()
                            .to_vec(),
                    )
                } else if first_line.starts_with("GET / ") {
                    (
                        "200 OK",
                        "application/json",
                        r#"{"MediaContainer":{"friendlyName":"Nexus Plex","platform":"Linux","platformVersion":"6.8","machineIdentifier":"plex-machine-001","version":"1.41.3.9314"}}"#
                            .as_bytes()
                            .to_vec(),
                    )
                } else if first_line.starts_with("GET /status/sessions ") {
                    (
                        "200 OK",
                        "application/json",
                        r#"{"MediaContainer":{"size":1,"Metadata":[{"ratingKey":"9001","grandparentRatingKey":"9000","grandparentTitle":"Andor","title":"One Way Out","type":"episode","parentIndex":1,"index":10,"year":2022,"duration":2700000,"viewOffset":1350000,"thumb":"/library/metadata/9001/thumb","User":{"id":42,"title":"Cassian"},"Player":{"machineIdentifier":"plex-client-tv","product":"Plex for LG","device":"LG OLED","state":"playing","address":"192.168.1.50","local":true},"Session":{"id":"plex-live-sess-1","bandwidth":18500,"location":"lan"},"TranscodeSession":{"key":"ts-plex-1","videoDecision":"transcode","audioDecision":"copy","container":"mp4","videoCodec":"h264","audioCodec":"eac3","transcodeHwEncoding":"nvenc","progress":62.5,"speed":3.4},"Media":[{"container":"mkv","videoCodec":"hevc","videoResolution":"4k","audioCodec":"eac3","audioChannels":6,"bitrate":18000}]}]}}"#
                            .as_bytes()
                            .to_vec(),
                    )
                } else if first_line.starts_with("GET /library/metadata/9001/thumb ") {
                    (
                        "200 OK",
                        "image/png",
                        b"\x89PNG\r\n\x1a\nmock-plex-artwork".to_vec(),
                    )
                } else {
                    ("404 Not Found", "application/json", b"{}".to_vec())
                };

                let hdr = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            });
        }
    });

    let server_url = format!("http://{}", addr);
    let saved_url =
        save_plex_server_configuration("Nexus Plex", &server_url, "plex-secret-7788", true)
            .expect("save plex config");
    assert_eq!(saved_url, server_url);

    // Test connection endpoint with masked token persists verified machineIdentifier
    let test_resp = test_streaming_server(Json(TestStreamingServerRequest {
        provider: "plex".to_string(),
        url: server_url.clone(),
        api_key: "****7788".into(),
    }))
    .await;
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_bytes = axum::body::to_bytes(test_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let test_json: serde_json::Value = serde_json::from_slice(&test_bytes).unwrap();
    assert_eq!(test_json["ok"], true);
    assert_eq!(test_json["server"]["serverId"], "plex-machine-001");
    assert_eq!(test_json["server"]["supportStage"], "active");
    assert_eq!(test_json["server"]["libraryCounts"]["movies"], 412);
    assert_eq!(test_json["server"]["libraryCounts"]["series"], 85);

    // Poll live sessions & record canonical watch-history snapshots
    let live_sessions = fetch_plex_live_sessions(
        "Nexus Plex",
        &server_url,
        "plex-secret-7788",
        Some("plex-machine-001"),
    )
    .await
    .expect("fetch plex live sessions");
    assert_eq!(live_sessions.len(), 1);
    assert_eq!(live_sessions[0].provider, "plex");
    assert_eq!(live_sessions[0].user_name, "Cassian");
    assert_eq!(live_sessions[0].series_name, "Andor");
    assert_eq!(live_sessions[0].item_name, "One Way Out");
    assert_eq!(live_sessions[0].play_method, "Transcode");
    assert_eq!(live_sessions[0].bitrate_bps, 18_500_000);
    assert_eq!(live_sessions[0].position_secs, 1350);
    assert_eq!(live_sessions[0].duration_secs, 2700);

    record_live_sessions_snapshot_for_source(
        "plex",
        &live_sessions,
        15,
        Some((&server_url, "plex-machine-001")),
    );

    let admin_dash = build_streaming_dashboard("30", "all", "all", true).await;
    let plex_srv = admin_dash
        .servers
        .iter()
        .find(|s| s.provider == "plex")
        .expect("plex server entry");
    assert_eq!(plex_srv.status, "connected");
    assert_eq!(plex_srv.support_stage, "active");
    assert_eq!(plex_srv.api_key_masked, "****7788");
    assert_eq!(admin_dash.active_sessions.len(), 1);
    assert_eq!(admin_dash.active_sessions[0].provider, "plex");
    assert!(admin_dash.active_sessions[0].started_at_observed);

    // Verify canonical observed_session row persisted in `streaming_history`
    let conn = af_db::get_conn().unwrap();
    let (persisted_title, persisted_prov): (String, String) = conn
        .query_row(
            "SELECT item_name, provider FROM streaming_history WHERE provider = 'plex' AND provenance = 'observed_session' LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("persisted plex observed_session");
    assert_eq!(persisted_prov, "plex");
    assert_eq!(persisted_title, "One Way Out");
    drop(conn);

    server_handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}
