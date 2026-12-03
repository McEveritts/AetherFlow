#![allow(clippy::await_holding_lock, clippy::type_complexity)]

use super::{init_isolated_streaming_db, TEST_STREAMING_DB_LOCK};
use crate::auth::AuthUser;
use crate::streaming_ext::dashboard::cached_provider_telemetry;
use crate::streaming_ext::jellyfin::do_jellyfin_request;
use crate::streaming_ext::monitor::record_live_sessions_snapshot_for_source;
use crate::streaming_ext::{
    build_streaming_dashboard, control_streaming_session, fetch_jellyfin_live_sessions,
    fetch_plex_live_sessions, format_observed_session_key, get_stored_emby_config_fail_closed,
    get_streaming_artwork, query_streaming_analytics, record_live_sessions_snapshot,
    save_emby_server_configuration, save_plex_server_configuration, send_jellyfin_session_command,
    sync_jellyfin_watch_history, sync_streaming_server_history, test_jellyfin_connection,
    test_streaming_server, SessionCommandReq, TestStreamingServerReq,
};
use axum::extract::{Extension, Path, Query};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json};
use rusqlite::params;
use std::collections::HashMap;
use std::time::Duration;

#[tokio::test]
async fn test_streaming_pinned_cached_degraded_telemetry_and_artwork_denial() {
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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

#[tokio::test]
async fn test_streaming_json_body_exact_cap_and_overflow() {
    let router = axum::Router::new()
        .route("/exact", axum::routing::get(|| async { "12345678" }))
        .route("/large", axum::routing::get(|| async { "123456789" }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let exact = do_jellyfin_request(
        reqwest::Method::GET,
        &format!("{base}/exact"),
        "",
        None,
        Duration::from_secs(2),
        8,
    )
    .await
    .unwrap();
    assert_eq!(exact.0, b"12345678");
    assert!(do_jellyfin_request(
        reqwest::Method::GET,
        &format!("{base}/large"),
        "",
        None,
        Duration::from_secs(2),
        8
    )
    .await
    .is_err());
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn test_watch_history_sync_does_not_fabricate_metadata_bytes_or_now_timestamps() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
async fn test_watch_history_sync_reports_upstream_item_failures() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("history_sync_failure");
    let app = axum::Router::new()
        .route(
            "/System/Info/Public",
            axum::routing::get(|| async { Json(serde_json::json!({"Id":"mock-summary-server"})) }),
        )
        .route(
            "/Users",
            axum::routing::get(|| async {
                Json(serde_json::json!([{ "Id": "viewer", "Name": "Viewer" }]))
            }),
        )
        .route(
            "/Users/:user/Items",
            axum::routing::get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    {
        let conn = af_db::get_conn().unwrap();
        let api_key = af_db::encrypt_key("test-sync-failure-key").unwrap();
        conn.execute(
            "INSERT INTO streaming_servers (provider, name, url, api_key, enabled) VALUES ('jellyfin', 'Unavailable History', ?1, ?2, 1)",
            params![server_url, api_key],
        )
        .unwrap();
    }
    let error = sync_jellyfin_watch_history().await.unwrap_err();
    assert!(error.to_string().contains("503"));
    server.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_fetch_live_sessions_and_session_command_capabilities() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("live_fetch_and_cmd");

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

                let body = if first_line.contains("GET /Sessions") {
                    serde_json::json!([
                        {
                            "Id": "sess-seek",
                            "UserId": "u-1",
                            "UserName": "claire",
                            "Client": "Swiftfin",
                            "DeviceName": "Apple TV",
                            "DeviceId": "atv-1",
                            "ApplicationVersion": "1.2",
                            "LastActivityDate": "2001-01-01T00:00:00Z",
                            "RemoteEndPoint": "192.168.1.99",
                            "SupportsMediaControl": true,
                            "Capabilities": {
                                "SupportsMediaControl": true,
                                "SupportedCommands": ["PlayState"]
                            },
                            "PlayState": {
                                "PositionTicks": 54_000_000_000i64,
                                "IsPaused": false,
                                "PlayMethod": "DirectPlay",
                                "PlaySessionId": "",
                                "MediaSourceId": "ms-1"
                            },
                            "NowPlayingItem": {
                                "Id": "item-seek-1",
                                "Name": "Dune",
                                "Type": "Movie",
                                "RunTimeTicks": 90_000_000_000i64,
                                "Container": "mkv",
                                "Bitrate": 20_000_000i64,
                                "Width": 3840,
                                "Height": 2160,
                                "MediaStreams": []
                            }
                        },
                        {
                            "Id": "sess-no-ws",
                            "UserId": "u-2",
                            "UserName": "dan",
                            "Client": "Roku",
                            "DeviceName": "Roku Ultra",
                            "DeviceId": "roku-1",
                            "SupportsMediaControl": false,
                            "PlayState": {
                                "PositionTicks": 10_000_000_000i64,
                                "IsPaused": false,
                                "PlayMethod": "DirectPlay"
                            },
                            "NowPlayingItem": {
                                "Id": "item-audio-1",
                                "Name": "Track 01",
                                "Type": "Audio",
                                "RunTimeTicks": 2_000_000_000i64,
                                "Container": "flac",
                                "Bitrate": 0,
                                "Width": 0,
                                "Height": 0,
                                "MediaStreams": []
                            }
                        }
                    ])
                    .to_string()
                } else {
                    "{}".to_string()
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

    let server_url = format!("http://{}", addr);
    {
        let conn = af_db::get_conn().unwrap();
        let enc_key = af_db::encrypt_key("test-cmd-key-1234").unwrap_or_default();
        conn.execute(
            "INSERT OR REPLACE INTO streaming_servers (provider, name, url, api_key, enabled) VALUES ('jellyfin', 'Mock JF', ?1, ?2, 1)",
            params![server_url, enc_key],
        )
        .unwrap();
    }

    // 1. Fetch live sessions: sess-seek is at 5400s (90m), but no bytes have been tracked in DB yet -> session_data_bytes must be 0, NOT 5400 * 2.5MB
    let live = fetch_jellyfin_live_sessions("Mock JF", &server_url, "test-cmd-key-1234")
        .await
        .expect("fetch live sessions");
    assert_eq!(live.len(), 2);
    assert_eq!(live[0].session_id, "sess-seek");
    assert_eq!(live[0].position_secs, 5400);
    assert_eq!(live[0].session_data_bytes, 0);
    assert_ne!(live[0].started_at, "2001-01-01T00:00:00Z");
    assert!(!live[0].can_send_message); // DisplayMessage not in SupportedCommands

    // Audio session without dimensions/streams must not fabricate H264/AAC/1080p FHD or 4Mbps
    assert_eq!(live[1].session_id, "sess-no-ws");
    assert_eq!(live[1].video_codec, "");
    assert_eq!(live[1].audio_codec, "");
    assert_eq!(live[1].video_resolution, "");
    assert_eq!(live[1].bitrate_bps, 0);

    record_live_sessions_snapshot("jellyfin", &live, 15);
    {
        let conn = af_db::get_conn().unwrap();
        let (watched, bytes): (i64, i64) = conn
            .query_row(
                "SELECT watched_secs, data_used_bytes FROM streaming_history WHERE item_id = 'item-seek-1' AND provenance = 'observed_session'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((watched, bytes), (0, 0));
        let samples: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM streaming_session_samples WHERE observed_secs = 0 AND playing = 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(samples > 0);
    }
    record_live_sessions_snapshot("jellyfin", &live, 15);
    {
        let conn = af_db::get_conn().unwrap();
        let seek_key =
            format_observed_session_key("jellyfin", "", "sess-seek", "", "item-seek-1", 1);
        conn.execute(
            "UPDATE streaming_history SET started_at = '2026-10-01 10:00:00' WHERE session_key = ?1",
            params![seek_key],
        )
        .unwrap();
    }
    let live_after = fetch_jellyfin_live_sessions("Mock JF", &server_url, "test-cmd-key-1234")
        .await
        .expect("fetch live sessions after tick");
    assert_eq!(live_after[0].session_data_bytes, 0);
    assert_eq!(live_after[0].started_at, "2026-10-01 10:00:00");

    // 3. Session command verification: non-existent session, missing DisplayMessage, and SupportsMediaControl=false
    let err_missing = send_jellyfin_session_command("non-existent-id", "pause", "", "")
        .await
        .unwrap_err();
    assert!(err_missing.to_string().contains("not found"));

    let err_no_msg = send_jellyfin_session_command("sess-seek", "message", "Admin", "Hello")
        .await
        .unwrap_err();
    assert!(err_no_msg.to_string().contains("DisplayMessage"));

    let err_no_ws = send_jellyfin_session_command("sess-no-ws", "pause", "", "")
        .await
        .unwrap_err();
    assert!(err_no_ws.to_string().contains("SupportsMediaControl=false"));

    server_handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_emby_server_config_save_guards_and_identity_reset() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
async fn test_emby_dashboard_artwork_and_session_control_dispatch() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("emby_dispatch_integration");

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

                if first_line.starts_with("GET /Items/emby-item-1/Images/Primary") {
                    let img = b"\x89PNG\r\n\x1a\nmock-emby-artwork";
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        img.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(img).await;
                    return;
                }

                if first_line.starts_with("POST /Sessions/emby-sess-1/Playing/Pause") {
                    let resp =
                        "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = stream.write_all(resp.as_bytes()).await;
                    return;
                }

                let body = if first_line.starts_with("GET /System/Info") {
                    r#"{"ServerName":"Mock Emby","Version":"4.8.10.0","Id":"emby-srv-live"}"#
                        .to_string()
                } else if first_line.starts_with("GET /Sessions") {
                    r#"[
                        {
                            "Id": "emby-sess-1",
                            "ServerId": "emby-srv-live",
                            "UserId": "emby-u-1",
                            "UserName": "alex",
                            "Client": "Emby Theater",
                            "DeviceName": "Shield TV",
                            "DeviceId": "shield-1",
                            "RemoteEndPoint": "10.10.0.42",
                            "SupportsMediaControl": true,
                            "SupportedCommands": ["Pause"],
                            "PlayState": {
                                "PositionTicks": 6000000000,
                                "IsPaused": false,
                                "PlayMethod": "DirectStream",
                                "PlaySessionId": "emby-ps-1"
                            },
                            "NowPlayingItem": {
                                "Id": "emby-item-1",
                                "Name": "Ex Machina",
                                "Type": "Movie",
                                "RunTimeTicks": 64800000000,
                                "ProductionYear": 2014,
                                "MediaStreams": [
                                    {"Type": "Video", "Codec": "hevc", "Width": 3840, "Height": 2160, "BitRate": 16000000},
                                    {"Type": "Audio", "Codec": "eac3", "Channels": 6, "Language": "eng", "BitRate": 640000}
                                ]
                            }
                        }
                    ]"#
                    .to_string()
                } else {
                    "{}".to_string()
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

    let server_url = format!("http://{}", addr);
    let admin = AuthUser {
        user_id: 1,
        username: "admin".to_string(),
        role: "admin".to_string(),
        jti: "test-jti".to_string(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };

    // Save Emby config via save_emby_server_configuration
    let saved_url =
        save_emby_server_configuration("Mock Emby", &server_url, "emby-live-key-9876", true)
            .expect("save mock emby config");
    assert_eq!(saved_url, server_url);

    // Test connection endpoint with masked key on same URL persists server_id and keeps support_stage = coming_soon
    let test_resp = test_streaming_server(Json(TestStreamingServerReq {
        provider: "emby".to_string(),
        url: server_url.clone(),
        api_key: "****9876".to_string(),
    }))
    .await
    .into_response();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_bytes = axum::body::to_bytes(test_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    let test_json: serde_json::Value = serde_json::from_slice(&test_bytes).unwrap();
    assert_eq!(test_json["ok"], true);
    assert_eq!(test_json["server"]["status"], "connected");
    assert_eq!(test_json["server"]["supportStage"], "coming_soon");
    assert_eq!(test_json["server"]["serverId"], "emby-srv-live");
    assert_eq!(test_json["server"]["version"], "4.8.10.0");

    // Record two 15s monitor snapshots so observed session metrics accumulate for Emby
    let live_sessions = crate::streaming_emby::fetch_emby_live_sessions(
        "Mock Emby",
        &server_url,
        "emby-live-key-9876",
        Some("emby-srv-live"),
    )
    .await
    .unwrap();
    record_live_sessions_snapshot("emby", &live_sessions, 15);
    record_live_sessions_snapshot("emby", &live_sessions, 15);

    // Dashboard reflects live Emby session, observed bytes, coming_soon stage, and redacts sensitive fields for non-admin
    let admin_dash = build_streaming_dashboard("30d", "all", "all", true).await;
    let emby_srv = admin_dash
        .servers
        .iter()
        .find(|s| s.provider == "emby")
        .expect("emby server entry");
    assert_eq!(emby_srv.support_stage, "coming_soon");
    assert_eq!(emby_srv.status, "connected");
    assert_eq!(emby_srv.server_id, "emby-srv-live");
    assert_eq!(emby_srv.api_key_masked, "****9876");
    assert_eq!(admin_dash.active_sessions.len(), 1);
    assert_eq!(admin_dash.active_sessions[0].provider, "emby");
    assert_eq!(admin_dash.active_sessions[0].session_id, "emby-sess-1");
    assert_eq!(admin_dash.active_sessions[0].ip_address, "10.10.0.42");
    assert_eq!(admin_dash.active_sessions[0].device_id, "shield-1");
    assert_eq!(admin_dash.active_sessions[0].device_name, "Shield TV");
    assert_eq!(admin_dash.active_sessions[0].session_data_bytes, 0);
    assert!(admin_dash.active_sessions[0].started_at_observed);

    let viewer_dash = build_streaming_dashboard("30d", "all", "all", false).await;
    let viewer_emby_srv = viewer_dash
        .servers
        .iter()
        .find(|s| s.provider == "emby")
        .unwrap();
    assert_eq!(viewer_emby_srv.api_key_masked, "");
    assert_eq!(viewer_dash.active_sessions[0].ip_address, "");
    assert_eq!(viewer_dash.active_sessions[0].device_id, "");
    assert_eq!(viewer_dash.active_sessions[0].device_name, "Shield TV");

    // Artwork proxy dispatches to Emby via explicit provider query
    let mut art_q = HashMap::new();
    art_q.insert("provider".to_string(), "emby".to_string());
    let art_resp = get_streaming_artwork(
        Extension(admin.clone()),
        Path("emby-item-1".to_string()),
        Query(art_q),
    )
    .await
    .into_response();
    assert_eq!(art_resp.status(), StatusCode::OK);
    let art_bytes = axum::body::to_bytes(art_resp.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(&art_bytes[..], b"\x89PNG\r\n\x1a\nmock-emby-artwork");

    // Session control: supported Pause command succeeds via observed-session provider resolution
    let pause_resp = control_streaming_session(
        axum::Extension(admin.clone()),
        Path("emby-sess-1".to_string()),
        HeaderMap::new(),
        Json(SessionCommandReq {
            command: "pause".to_string(),
            header: String::new(),
            message: String::new(),
            provider: String::new(),
        }),
    )
    .await
    .into_response();
    assert_eq!(pause_resp.status(), StatusCode::OK);

    // Session control: unsupported DisplayMessage is rejected because SupportedCommands only has ["Pause"]
    let msg_resp = control_streaming_session(
        axum::Extension(admin),
        Path("emby-sess-1".to_string()),
        HeaderMap::new(),
        Json(SessionCommandReq {
            command: "message".to_string(),
            header: "Notice".to_string(),
            message: "Hello".to_string(),
            provider: "emby".to_string(),
        }),
    )
    .await
    .into_response();
    assert_eq!(msg_resp.status(), StatusCode::BAD_REQUEST);

    server_handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_plex_live_telemetry_canonical_history_and_server_probe() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    let test_resp = test_streaming_server(Json(TestStreamingServerReq {
        provider: "plex".to_string(),
        url: server_url.clone(),
        api_key: "****7788".to_string(),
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

#[tokio::test]
async fn test_jellyfin_summary_sync_partial_vs_completed_batches_and_deterministic_sort() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let db_path = init_isolated_streaming_db("jellyfin_summary_sync_paged");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_sort = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen_sort_srv = std::sync::Arc::clone(&seen_sort);

    let server_handle = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let seen_flag = std::sync::Arc::clone(&seen_sort_srv);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let body = if first_line.contains("/System/Info") {
                    serde_json::json!({
                        "Id": "jf-paged-srv",
                        "ServerName": "Paged Jellyfin",
                        "Version": "10.10.6",
                        "OperatingSystem": "Linux"
                    })
                    .to_string()
                } else if first_line.contains("GET /Users ") || first_line.contains("GET /Users?") {
                    serde_json::json!([
                        { "Id": "u-1", "Name": "alice" },
                        { "Id": "u-2", "Name": "bob" }
                    ])
                    .to_string()
                } else if first_line.contains("Filters=IsPlayed")
                    && first_line.contains("/Users/u-1/Items")
                {
                    if first_line.contains("SortBy=SortName,Id&SortOrder=Ascending") {
                        seen_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let start_idx: usize = first_line
                        .split("StartIndex=")
                        .nth(1)
                        .and_then(|s| s.split([' ', '&']).next())
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(0);
                    let total = 950usize; // 10 pages of 100 -> exceeds 8-page batch budget!
                    if start_idx >= total {
                        serde_json::json!({ "TotalRecordCount": total, "Items": [] }).to_string()
                    } else {
                        let take = (total - start_idx).min(100);
                        let items: Vec<serde_json::Value> = (start_idx..start_idx + take)
                            .map(|i| {
                                serde_json::json!({
                                    "Id": format!("item-{i:04}"),
                                    "Name": format!("Movie {i:04}"),
                                    "Type": "Movie",
                                    "RunTimeTicks": 36_000_000_000i64,
                                    "UserData": {
                                        "Played": true,
                                        "PlayedPercentage": 100.0,
                                        "LastPlayedDate": "2026-10-20T20:00:00Z"
                                    }
                                })
                            })
                            .collect();
                        serde_json::json!({
                            "TotalRecordCount": total,
                            "Items": items
                        })
                        .to_string()
                    }
                } else {
                    serde_json::json!({ "TotalRecordCount": 0, "Items": [] }).to_string()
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
        let conn = af_db::get_conn().unwrap();
        let enc_key = af_db::encrypt_key("paged-sync-token-1234").unwrap_or_default();
        conn.execute(
            "INSERT OR REPLACE INTO streaming_servers (provider, name, url, api_key, enabled) VALUES ('jellyfin', 'Paged Jellyfin', ?1, ?2, 1)",
            params![format!("http://{}", addr), enc_key],
        )
        .unwrap();
    }

    let admin = AuthUser {
        user_id: 1,
        username: "admin".to_string(),
        role: "admin".to_string(),
        jti: "jti-sync".to_string(),
        plugin_id: None,
        plugin_scopes: Vec::new(),
    };

    // First HTTP sync: consumes 8 pages (800 items), returns partial batch with has_more=true
    let resp1 = sync_streaming_server_history(
        Extension(admin.clone()),
        Path("jellyfin".to_string()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp1.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(seen_sort.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(body1["imported"], 800);
    assert_eq!(body1["complete"], false);
    assert_eq!(body1["has_more"], true);
    assert_eq!(body1["remaining_sources"], 4);
    assert_eq!(body1["next_offset"], 800);
    assert_eq!(
        body1["message"],
        "Jellyfin watch history batch synchronized (more items remain; run sync again to continue)"
    );

    // Second HTTP sync: finishes remaining 150 items + remaining empty sources, returns complete=true
    let resp2 = sync_streaming_server_history(
        Extension(admin),
        Path("jellyfin".to_string()),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(resp2.status(), StatusCode::OK);
    let body2: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(resp2.into_body(), 64 * 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(body2["imported"], 150);
    assert_eq!(body2["complete"], true);
    assert_eq!(body2["has_more"], false);
    assert_eq!(body2["remaining_sources"], 0);
    assert!(body2["next_offset"].is_null());
    assert_eq!(body2["message"], "Jellyfin watch history synchronized");

    server_handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_plex_and_jellyfin_sessions_compute_buffer_ahead_speed_and_throttled() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("plex_jf_buffer_speed_throttled");

    let app = axum::Router::new()
        .route(
            "/status/sessions",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "MediaContainer": {
                        "Metadata": [
                            {
                                "ratingKey": "9001",
                                "title": "The Silent Meridian",
                                "grandparentTitle": "Orbital Drift",
                                "type": "episode",
                                "parentIndex": 2,
                                "index": 7,
                                "duration": 3480000,
                                "viewOffset": 1340000,
                                "Session": { "id": "px-tc-1", "location": "lan", "bandwidth": 14800 },
                                "Player": { "product": "Plex Web", "device": "Firefox", "version": "4.142.1", "address": "10.0.0.22", "state": "playing" },
                                "User": { "id": "u-1", "title": "sam" },
                                "Media": [{
                                    "container": "mkv",
                                    "videoCodec": "hevc",
                                    "videoResolution": "1080",
                                    "audioCodec": "eac3",
                                    "audioChannels": 6,
                                    "Part": [{
                                        "Stream": [
                                            { "streamType": 3, "selected": true, "codec": "pgs", "languageCode": "eng", "decision": "burn" }
                                        ]
                                    }]
                                }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-tc-1",
                                    "videoDecision": "transcode",
                                    "audioDecision": "transcode",
                                    "container": "mp4",
                                    "videoCodec": "h264",
                                    "audioCodec": "aac",
                                    "transcodeHwEncoding": "nvenc",
                                    "maxOffsetAvailable": 1474.2,
                                    "progress": 60.0,
                                    "speed": 4.2,
                                    "throttled": true
                                }
                            },
                            {
                                "ratingKey": "9002",
                                "title": "Direct Movie",
                                "type": "movie",
                                "duration": 7200000,
                                "viewOffset": 1800000,
                                "Session": { "id": "px-dp-1", "location": "lan", "bandwidth": 28000 },
                                "Player": { "product": "Plex TV", "device": "Apple TV", "address": "10.0.0.23", "state": "playing" },
                                "User": { "id": "u-2", "title": "alex" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "4k", "audioCodec": "truehd", "audioChannels": 8 }]
                            },
                            {
                                "ratingKey": "9003",
                                "title": "Numeric String Stream",
                                "type": "movie",
                                "duration": "3000000",
                                "viewOffset": "1000000",
                                "Session": { "id": "px-str-1", "location": "wan", "bandwidth": "8000" },
                                "Player": { "product": "Plex iOS", "device": "iPhone", "address": "198.51.100.12", "state": "paused" },
                                "User": { "id": "u-3", "title": "jordan" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "1080", "audioCodec": "dts", "audioChannels": "6" }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-str-1",
                                    "videoDecision": "transcode",
                                    "audioDecision": "transcode",
                                    "container": "mp4",
                                    "videoCodec": "h264",
                                    "audioCodec": "aac",
                                    "transcodeHwEncoding": "software",
                                    "maxOffsetAvailable": "0",
                                    "progress": "50.0",
                                    "speed": "3.5",
                                    "throttled": "1"
                                }
                            },
                            {
                                "ratingKey": "9004",
                                "title": "Plex DirectStream Remux",
                                "type": "movie",
                                "duration": 3000000,
                                "viewOffset": 1000000,
                                "Session": { "id": "px-ds-1", "location": "lan", "bandwidth": 12000 },
                                "Player": { "product": "Plex Web", "device": "Chrome", "address": "10.0.0.24", "state": "playing" },
                                "User": { "id": "u-4", "title": "taylor" },
                                "Media": [{ "container": "mkv", "videoCodec": "h264", "videoResolution": "1080", "audioCodec": "aac", "audioChannels": 2 }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-ds-1",
                                    "videoDecision": "copy",
                                    "audioDecision": "copy",
                                    "container": "mp4",
                                    "transcodeHwEncoding": "vaapi",
                                    "maxOffsetAvailable": -1,
                                    "progress": 60.0,
                                    "speed": -2.0,
                                    "throttled": 0
                                }
                            },
                            {
                                "ratingKey": "9005",
                                "title": "Zero Offset No Progress",
                                "type": "movie",
                                "duration": 3000000,
                                "viewOffset": 1000000,
                                "Session": { "id": "px-zero-1", "location": "lan", "bandwidth": 6000 },
                                "Player": { "product": "Plex Web", "device": "Safari", "address": "10.0.0.25", "state": "playing" },
                                "User": { "id": "u-5", "title": "riley" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "1080", "audioCodec": "aac", "audioChannels": 2 }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-zero-1",
                                    "videoDecision": "transcode",
                                    "audioDecision": "copy",
                                    "container": "mp4",
                                    "transcodeHwRequested": "1",
                                    "maxOffsetAvailable": 0,
                                    "speed": 0.04,
                                    "throttled": false
                                }
                            },
                            {
                                "ratingKey": "9006",
                                "title": "Negative Offset No Progress",
                                "type": "movie",
                                "duration": 3000000,
                                "viewOffset": 1000000,
                                "Session": { "id": "px-neg-1", "location": "lan", "bandwidth": 6000 },
                                "Player": { "product": "Plex Web", "device": "Edge", "address": "10.0.0.26", "state": "playing" },
                                "User": { "id": "u-6", "title": "morgan" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "1080", "audioCodec": "aac", "audioChannels": 2 }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-neg-1",
                                    "videoDecision": "transcode",
                                    "audioDecision": "copy",
                                    "container": "mp4",
                                    "maxOffsetAvailable": -1
                                }
                            }
                        ]
                    }
                }))
            }),
        )
        .route(
            "/Sessions",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!([
                    {
                        "Id": "jf-tc-1",
                        "ServerId": "srv-jf-1",
                        "UserId": "u1",
                        "UserName": "maya",
                        "Client": "Swiftfin",
                        "DeviceName": "iPhone 16",
                        "ApplicationVersion": "1.3.0",
                        "RemoteEndPoint": "198.51.100.89",
                        "NowPlayingItem": {
                            "Id": "it-1",
                            "Name": "Woe's Hollow",
                            "Type": "Episode",
                            "SeriesName": "Severance",
                            "ParentIndexNumber": 2,
                            "IndexNumber": 4,
                            "RunTimeTicks": 31_200_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 18_900_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "VideoCodec": "h264",
                            "AudioCodec": "aac",
                            "CompletionPercentage": 74.2,
                            "Framerate": 118.4,
                            "HardwareAccelerationType": "nvenc",
                            "TranscodeReasons": ["ContainerBitrateExceedsLimit"]
                        }
                    },
                    {
                        "Id": "jf-null-pct",
                        "ServerId": "srv-jf-1",
                        "UserId": "u2",
                        "UserName": "casey",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Firefox",
                        "ApplicationVersion": "10.10.6",
                        "RemoteEndPoint": "10.0.0.50",
                        "NowPlayingItem": {
                            "Id": "it-2",
                            "Name": "Null Completion Stream",
                            "Type": "Movie",
                            "RunTimeTicks": 30_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 10_000_000_000_i64,
                            "IsPaused": true,
                            "PlayMethod": "DirectStream"
                        },
                        "TranscodingInfo": {
                            "Container": "mp4",
                            "IsVideoDirect": true,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "CompletionPercentage": null,
                            "Framerate": 0.0,
                            "HardwareAccelerationType": "vaapi",
                            "TranscodeReasons": ["AudioCodecNotSupported"]
                        }
                    },
                    {
                        "Id": "jf-paused-buf",
                        "ServerId": "srv-jf-1",
                        "UserId": "u3",
                        "UserName": "drew",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "ApplicationVersion": "10.10.6",
                        "RemoteEndPoint": "10.0.0.51",
                        "NowPlayingItem": {
                            "Id": "it-3",
                            "Name": "Paused Transcode Buffer",
                            "Type": "Movie",
                            "RunTimeTicks": 30_000_000_000_i64,
                            "Container": "mkv",
                            "Bitrate": 8_000_000
                        },
                        "PlayState": {
                            "PositionTicks": 10_000_000_000_i64,
                            "IsPaused": true,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "VideoCodec": "h264",
                            "CompletionPercentage": 60.0,
                            "Framerate": 45.0,
                            "HardwareAccelerationType": "software",
                            "TranscodeReasons": ["VideoCodecNotSupported"]
                        }
                    },
                    {
                        "Id": "jf-audio-only-tc",
                        "ServerId": "srv-jf-1",
                        "UserId": "u4",
                        "UserName": "erin",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "ApplicationVersion": "10.10.6",
                        "RemoteEndPoint": "10.0.0.52",
                        "NowPlayingItem": {
                            "Id": "it-4",
                            "Name": "Audio Only Transcode",
                            "Type": "Movie",
                            "RunTimeTicks": 30_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 10_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": true,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "CompletionPercentage": 50.0,
                            "Framerate": 0.0,
                            "HardwareAccelerationType": "vaapi",
                            "TranscodeReasons": ["AudioCodecNotSupported"]
                        }
                    }
                ]))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let plex_sessions = fetch_plex_live_sessions("Plex", &base_url, "tok", None)
        .await
        .unwrap();
    assert_eq!(plex_sessions.len(), 6);
    // Prefers maxOffsetAvailable (1474s - 1340s = 134s) over progress (60%)
    assert_eq!(plex_sessions[0].buffered_secs, Some(134));
    assert_eq!(plex_sessions[0].transcode_throttled, Some(true));
    assert_eq!(plex_sessions[0].transcode_speed, Some(4.2));
    assert_eq!(plex_sessions[0].transcode_fps, 0.0);
    assert!(!plex_sessions[0].started_at_observed);
    assert!(plex_sessions[0]
        .transcode_reasons
        .contains(&"SubtitleBurnIn".to_string()));
    // DirectPlay has no server-side buffer
    assert_eq!(plex_sessions[1].buffered_secs, None);
    assert_eq!(plex_sessions[1].transcode_throttled, None);
    // Numeric strings + maxOffsetAvailable == "0" falls back to progress "50.0" (1500 - 1000 = 500s)
    // Paused session keeps its buffer.
    assert_eq!(plex_sessions[2].state, "paused");
    assert_eq!(plex_sessions[2].duration_secs, 3000);
    assert_eq!(plex_sessions[2].position_secs, 1000);
    assert_eq!(plex_sessions[2].audio_channels, 6);
    assert_eq!(plex_sessions[2].bitrate_bps, 8_000_000);
    assert_eq!(plex_sessions[2].buffered_secs, Some(500));
    assert_eq!(plex_sessions[2].transcode_speed, Some(3.5));
    assert_eq!(plex_sessions[2].transcode_fps, 0.0);
    assert_eq!(plex_sessions[2].transcode_throttled, Some(true));
    assert_eq!(plex_sessions[2].hw_accel, "software");
    // Plex DirectStream with negative maxOffsetAvailable falls back to progress 60% (1800 - 1000 = 800s);
    // negative speed is dropped; HW engine is cleared for DirectStream.
    assert_eq!(plex_sessions[3].play_method, "DirectStream");
    assert_eq!(plex_sessions[3].buffered_secs, Some(800));
    assert_eq!(plex_sessions[3].transcode_speed, None);
    assert_eq!(plex_sessions[3].transcode_throttled, Some(false));
    assert_eq!(plex_sessions[3].hw_accel, "");
    // maxOffsetAvailable == 0 with no progress => Some(0); sub-0.05 speed rounds to 0.0 => None;
    // transcodeHwRequested alone without a real HW engine => "software" (OR3 + contract 8)
    assert_eq!(plex_sessions[4].buffered_secs, Some(0));
    assert_eq!(plex_sessions[4].transcode_speed, None);
    assert_eq!(plex_sessions[4].transcode_fps, 0.0);
    assert_eq!(plex_sessions[4].hw_accel, "software");
    // maxOffsetAvailable == -1 with no progress => None; transcode without HW engine => "software"
    assert_eq!(plex_sessions[5].buffered_secs, None);
    assert_eq!(plex_sessions[5].hw_accel, "software");

    let jf_sessions = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert_eq!(jf_sessions.len(), 4);
    // 74.2% of 3120s = 2315s; 2315 - 1890 = 425s
    assert_eq!(jf_sessions[0].buffered_secs, Some(425));
    assert_eq!(jf_sessions[0].hw_accel, "NVENC");
    assert!(!jf_sessions[0].started_at_observed);
    // CompletionPercentage: null -> buffered_secs None; DirectStream clears server-level VAAPI hw_accel
    assert_eq!(jf_sessions[1].state, "paused");
    assert_eq!(jf_sessions[1].play_method, "DirectStream");
    assert_eq!(jf_sessions[1].buffered_secs, None);
    assert_eq!(jf_sessions[1].hw_accel, "");
    // Paused Jellyfin transcode keeps its buffer (60% of 3000s - 1000s = 800s), persists "software" sentinel
    assert_eq!(jf_sessions[2].state, "paused");
    assert_eq!(jf_sessions[2].bandwidth_mbps, 0.0);
    assert_eq!(jf_sessions[2].buffered_secs, Some(800));
    assert_eq!(jf_sessions[2].hw_accel, "software");
    assert!(!jf_sessions[2].started_at_observed);
    // Audio-only Jellyfin transcode (IsVideoDirect: true) clears server-level VAAPI engine -> "audio-only"
    assert_eq!(jf_sessions[3].play_method, "Transcode");
    assert!(jf_sessions[3].is_video_direct);
    assert_eq!(jf_sessions[3].hw_accel, "audio-only");
    assert!(!af_services::is_hardware_accel(&jf_sessions[3].hw_accel));

    // Demo sessions report stable anchored observed start times and Jellyfin demo drops Plex-only fields
    let demo_sessions_1 = crate::streaming_ext::get_synthetic_demo_sessions();
    let demo_sessions_2 = crate::streaming_ext::get_synthetic_demo_sessions();
    assert!(!demo_sessions_1.is_empty());
    assert!(demo_sessions_1.iter().all(|s| s.started_at_observed));
    assert_eq!(demo_sessions_1[0].started_at, demo_sessions_2[0].started_at);
    let jf_demo_tc = demo_sessions_1
        .iter()
        .find(|s| s.session_id == "demo-sess-02")
        .expect("demo jellyfin transcode session");
    assert_eq!(jf_demo_tc.transcode_speed, None);
    assert_eq!(jf_demo_tc.transcode_throttled, None);

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_end_to_end_provider_json_to_monitor_to_analytics_hw_accel_breakdown() {
    use crate::streaming_emby::{normalize_emby_session, EmbySessionRaw};
    use crate::streaming_ext::query_streaming_analytics;

    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("e2e_hw_accel_pipeline");

    let app = axum::Router::new()
        .route(
            "/Sessions",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!([
                    {
                        "Id": "jf-e2e-sw",
                        "ServerId": "srv-jf-e2e",
                        "UserId": "u1",
                        "UserName": "alice",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Firefox",
                        "RemoteEndPoint": "10.0.0.10",
                        "NowPlayingItem": {
                            "Id": "item-jf-sw",
                            "Name": "CPU Movie",
                            "Type": "Movie",
                            "RunTimeTicks": 36_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 6_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "VideoCodec": "h264",
                            "HardwareAccelerationType": "none"
                        }
                    },
                    {
                        "Id": "jf-e2e-audio",
                        "ServerId": "srv-jf-e2e",
                        "UserId": "u2",
                        "UserName": "bob",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.11",
                        "NowPlayingItem": {
                            "Id": "item-jf-audio",
                            "Name": "Audio Only Movie",
                            "Type": "Movie",
                            "RunTimeTicks": 36_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 6_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": true,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "vaapi"
                        }
                    },
                    {
                        "Id": "jf-e2e-hw",
                        "ServerId": "srv-jf-e2e",
                        "UserId": "u3",
                        "UserName": "carol",
                        "Client": "Swiftfin",
                        "DeviceName": "iPhone",
                        "RemoteEndPoint": "10.0.0.12",
                        "NowPlayingItem": {
                            "Id": "item-jf-hw",
                            "Name": "NVENC Movie",
                            "Type": "Movie",
                            "RunTimeTicks": 36_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 6_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "VideoCodec": "h264",
                            "HardwareAccelerationType": "nvenc"
                        }
                    }
                ]))
            }),
        )
        .route(
            "/status/sessions",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "MediaContainer": {
                        "Metadata": [
                            {
                                "ratingKey": "5001",
                                "title": "Plex CPU Fallback",
                                "type": "movie",
                                "duration": 3600000,
                                "viewOffset": 600000,
                                "Session": { "id": "px-e2e-sw", "location": "lan", "bandwidth": 8000 },
                                "Player": { "product": "Plex Web", "device": "Chrome", "address": "10.0.0.20", "state": "playing" },
                                "User": { "id": "pu1", "title": "dave" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "1080", "audioCodec": "aac", "audioChannels": 2 }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-e2e-sw",
                                    "videoDecision": "transcode",
                                    "audioDecision": "copy",
                                    "container": "mp4",
                                    "videoCodec": "h264",
                                    "transcodeHwRequested": true
                                }
                            },
                            {
                                "ratingKey": "5002",
                                "title": "Plex QSV Encode",
                                "type": "movie",
                                "duration": 3600000,
                                "viewOffset": 600000,
                                "Session": { "id": "px-e2e-hw", "location": "lan", "bandwidth": 8000 },
                                "Player": { "product": "Plex Web", "device": "Firefox", "address": "10.0.0.21", "state": "playing" },
                                "User": { "id": "pu2", "title": "eve" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "1080", "audioCodec": "aac", "audioChannels": 2 }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-e2e-hw",
                                    "videoDecision": "transcode",
                                    "audioDecision": "copy",
                                    "container": "mp4",
                                    "videoCodec": "h264",
                                    "transcodeHwEncoding": "qsv"
                                }
                            },
                            {
                                "ratingKey": "5003",
                                "title": "Plex Audio Only Transcode",
                                "type": "movie",
                                "duration": 3600000,
                                "viewOffset": 600000,
                                "Session": { "id": "px-e2e-audio", "location": "lan", "bandwidth": 8000 },
                                "Player": { "product": "Plex Web", "device": "Safari", "address": "10.0.0.22", "state": "playing" },
                                "User": { "id": "pu3", "title": "zoe" },
                                "Media": [{ "container": "mkv", "videoCodec": "hevc", "videoResolution": "1080", "audioCodec": "dts", "audioChannels": 6 }],
                                "TranscodeSession": {
                                    "key": "/transcode/sessions/px-e2e-audio",
                                    "videoDecision": "copy",
                                    "audioDecision": "transcode",
                                    "container": "mp4",
                                    "audioCodec": "aac",
                                    "transcodeHwEncoding": "vaapi"
                                }
                            }
                        ]
                    }
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let jf_sessions = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    let plex_sessions = fetch_plex_live_sessions("Plex", &base_url, "tok", None)
        .await
        .unwrap();
    let emby_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-e2e-sw",
        "ServerId": "srv-em-e2e",
        "UserId": "eu1",
        "UserName": "frank",
        "Client": "Emby Web",
        "DeviceName": "Edge",
        "RemoteEndPoint": "10.0.0.30",
        "NowPlayingItem": {
            "Id": "item-em-sw",
            "Name": "Emby CPU Movie",
            "Type": "Movie",
            "RunTimeTicks": 36_000_000_000_i64,
            "Container": "mkv"
        },
        "PlayState": {
            "PositionTicks": 6_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "ts",
            "IsVideoDirect": false,
            "IsAudioDirect": true,
            "VideoCodec": "h264",
            "VideoEncoderHwAccel": "software"
        }
    }))
    .unwrap();
    let emby_session = normalize_emby_session(emby_raw, "Emby", Some("srv-em-e2e"), None)
        .unwrap()
        .unwrap();
    let emby_audio_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-e2e-audio",
        "ServerId": "srv-em-e2e",
        "UserId": "eu2",
        "UserName": "ivan",
        "Client": "Emby Web",
        "DeviceName": "Edge",
        "RemoteEndPoint": "10.0.0.31",
        "NowPlayingItem": {
            "Id": "item-em-audio",
            "Name": "Emby Audio Only Movie",
            "Type": "Movie",
            "RunTimeTicks": 36_000_000_000_i64,
            "Container": "mkv"
        },
        "PlayState": {
            "PositionTicks": 6_000_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "Transcode"
        },
        "TranscodingInfo": {
            "Container": "ts",
            "IsVideoDirect": true,
            "IsAudioDirect": false,
            "AudioCodec": "aac",
            "VideoEncoderIsHardware": true,
            "HardwareAccelerationType": "vaapi"
        }
    }))
    .unwrap();
    let emby_audio_session =
        normalize_emby_session(emby_audio_raw, "Emby", Some("srv-em-e2e"), None)
            .unwrap()
            .unwrap();
    let emby_sessions = vec![emby_session, emby_audio_session];

    assert_eq!(jf_sessions[1].hw_accel, "audio-only");
    assert_eq!(plex_sessions[2].hw_accel, "audio-only");
    assert_eq!(emby_sessions[1].hw_accel, "audio-only");

    // Live summary counts audio-only transcodes in transcode_count, but in neither hw nor sw counts.
    let mut all_live = Vec::new();
    all_live.extend(jf_sessions.iter().cloned());
    all_live.extend(plex_sessions.iter().cloned());
    all_live.extend(emby_sessions.iter().cloned());
    let live_summary = crate::streaming_ext::dashboard::summarize_live_sessions(&all_live, false);
    assert_eq!(live_summary.transcode_count, 8);
    assert_eq!(live_summary.hw_transcode_count, 2);
    assert_eq!(live_summary.sw_transcode_count, 3);

    // Persist observed sessions through the monitor snapshot path
    record_live_sessions_snapshot("jellyfin", &jf_sessions, 15);
    record_live_sessions_snapshot("plex", &plex_sessions, 15);
    record_live_sessions_snapshot("emby", &emby_sessions, 15);

    // Insert an imported transcode with empty hw_accel and one with literal "unknown",
    // and ensure watched_secs satisfies minimum_watch_secs policy (default 0)
    {
        let conn = af_db::get_conn().unwrap();
        let now_str = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
        conn.execute(
            "INSERT INTO streaming_history (session_key, provider, server_name, user_name, client_name, item_id, item_name, item_type, play_method, hw_accel, watched_secs, started_at, last_seen_at, ended_at, is_active, provenance, policy_status)
             VALUES ('import:empty:1', 'jellyfin', 'Jellyfin', 'grace', 'Import', 'imp-1', 'Imported Empty', 'Movie', 'Transcode', '', 600, ?1, ?1, ?1, 0, 'imported_event', 'included')",
            params![now_str],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO streaming_history (session_key, provider, server_name, user_name, client_name, item_id, item_name, item_type, play_method, hw_accel, watched_secs, started_at, last_seen_at, ended_at, is_active, provenance, policy_status)
             VALUES ('import:literal-unknown:2', 'jellyfin', 'Jellyfin', 'heidi', 'Import', 'imp-2', 'Imported Unknown', 'Movie', 'Transcode', 'unknown', 600, ?1, ?1, ?1, 0, 'imported_event', 'included')",
            params![now_str],
        )
        .unwrap();
        conn.execute(
            "UPDATE streaming_history SET watched_secs = 600 WHERE provenance = 'observed_session'",
            [],
        )
        .unwrap();
    }

    let analytics = query_streaming_analytics(30, "all", "all", false, true, 0.0);
    let hw_map: HashMap<_, _> = analytics
        .hw_accel_breakdown
        .iter()
        .map(|e| (e.label.as_str(), e.count))
        .collect();
    // 3 observed software video transcodes (Jellyfin CPU, Plex requested-only, Emby CPU)
    assert_eq!(hw_map.get("Software"), Some(&3));
    // 3 observed audio-only transcodes (Jellyfin, Plex, Emby) -> "Audio only" bucket (Contract 12)
    assert_eq!(hw_map.get("Audio only"), Some(&3));
    // 2 unknown transcodes (imported empty "" + literal "unknown" folded together)
    assert_eq!(hw_map.get("Unknown"), Some(&2));
    assert_eq!(hw_map.get("UNKNOWN"), None);
    assert_eq!(hw_map.get("NVENC"), Some(&1));
    assert_eq!(hw_map.get("QSV"), Some(&1));
    assert_eq!(hw_map.len(), 5);

    // Re-fetching live sessions after monitor snapshot must observe started_at_observed = true
    let jf_after = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert!(jf_after.iter().all(|s| s.started_at_observed));

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_jellyfin_remux_music_transcode_and_missing_transcoding_info_classification() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("jf_contract15_classification");

    let app = axum::Router::new().route(
        "/Sessions",
        axum::routing::get(|| async {
            axum::Json(serde_json::json!([
                // 1. Jellyfin container remux: PlayMethod=Transcode with IsVideoDirect && IsAudioDirect
                {
                    "Id": "jf-remux",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u1",
                    "UserName": "alice",
                    "Client": "Jellyfin Web",
                    "DeviceName": "Chrome",
                    "RemoteEndPoint": "10.0.0.10",
                    "NowPlayingItem": {
                        "Id": "it-remux",
                        "Name": "Remux Movie",
                        "Type": "Movie",
                        "RunTimeTicks": 30_000_000_000_i64,
                        "Container": "mkv",
                        "MediaStreams": [
                            { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080 },
                            { "Type": "Audio", "Codec": "aac", "Channels": 2, "IsDefault": true }
                        ]
                    },
                    "PlayState": {
                        "PositionTicks": 10_000_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcode"
                    },
                    "TranscodingInfo": {
                        "Container": "ts",
                        "IsVideoDirect": true,
                        "IsAudioDirect": true,
                        "CompletionPercentage": 60.0,
                        "HardwareAccelerationType": "vaapi"
                    }
                },
                // 2. Jellyfin music transcode (Audio): IsVideoDirect=false, server reports VAAPI -> audio-only
                {
                    "Id": "jf-music-tc",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u2",
                    "UserName": "bob",
                    "Client": "Finamp",
                    "DeviceName": "Pixel",
                    "RemoteEndPoint": "10.0.0.11",
                    "NowPlayingItem": {
                        "Id": "it-music",
                        "Name": "Lossless Track",
                        "Type": "Audio",
                        "RunTimeTicks": 2_400_000_000_i64,
                        "Container": "flac",
                        "MediaStreams": [
                            { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                        ]
                    },
                    "PlayState": {
                        "PositionTicks": 600_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcode"
                    },
                    "TranscodingInfo": {
                        "Container": "mp3",
                        "IsVideoDirect": false,
                        "IsAudioDirect": false,
                        "AudioCodec": "mp3",
                        "HardwareAccelerationType": "vaapi"
                    }
                },
                // 3. Jellyfin AudioBook transcode with server NVENC -> audio-only
                {
                    "Id": "jf-audiobook-tc",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u3",
                    "UserName": "carol",
                    "Client": "Jellyfin Web",
                    "DeviceName": "Safari",
                    "RemoteEndPoint": "10.0.0.12",
                    "NowPlayingItem": {
                        "Id": "it-book",
                        "Name": "Chapter 1",
                        "Type": "AudioBook",
                        "RunTimeTicks": 10_000_000_000_i64,
                        "Container": "m4b"
                    },
                    "PlayState": {
                        "PositionTicks": 1_000_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcoding"
                    },
                    "TranscodingInfo": {
                        "Container": "mp3",
                        "IsVideoDirect": false,
                        "IsAudioDirect": false,
                        "AudioCodec": "mp3",
                        "HardwareAccelerationType": "nvenc"
                    }
                },
                // 4. Jellyfin MusicVideo WITHOUT video stream -> audio-only
                {
                    "Id": "jf-mv-no-video",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u4",
                    "UserName": "dan",
                    "Client": "Jellyfin Web",
                    "DeviceName": "Firefox",
                    "RemoteEndPoint": "10.0.0.13",
                    "NowPlayingItem": {
                        "Id": "it-mv-audio",
                        "Name": "Audio Only MV",
                        "Type": "MusicVideo",
                        "RunTimeTicks": 3_000_000_000_i64,
                        "Container": "flac",
                        "MediaStreams": [
                            { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                        ]
                    },
                    "PlayState": {
                        "PositionTicks": 500_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcode"
                    },
                    "TranscodingInfo": {
                        "Container": "aac",
                        "IsVideoDirect": false,
                        "IsAudioDirect": false,
                        "AudioCodec": "aac",
                        "HardwareAccelerationType": "nvenc"
                    }
                },
                // 5. Jellyfin MusicVideo WITH video stream -> video transcode using NVENC
                {
                    "Id": "jf-mv-with-video",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u5",
                    "UserName": "erin",
                    "Client": "Jellyfin Web",
                    "DeviceName": "Firefox",
                    "RemoteEndPoint": "10.0.0.14",
                    "NowPlayingItem": {
                        "Id": "it-mv-video",
                        "Name": "Concert MV",
                        "Type": "MusicVideo",
                        "RunTimeTicks": 3_000_000_000_i64,
                        "Container": "mkv",
                        "MediaStreams": [
                            { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080 },
                            { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                        ]
                    },
                    "PlayState": {
                        "PositionTicks": 500_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcode"
                    },
                    "TranscodingInfo": {
                        "Container": "ts",
                        "IsVideoDirect": false,
                        "IsAudioDirect": false,
                        "VideoCodec": "h264",
                        "AudioCodec": "aac",
                        "HardwareAccelerationType": "nvenc"
                    }
                },
                // 6. Jellyfin "Transcoding" with NO TranscodingInfo -> normalized Transcode, is_video_direct=false
                {
                    "Id": "jf-transcoding-no-ti",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u6",
                    "UserName": "frank",
                    "Client": "Jellyfin Web",
                    "DeviceName": "Edge",
                    "RemoteEndPoint": "10.0.0.15",
                    "NowPlayingItem": {
                        "Id": "it-no-ti-1",
                        "Name": "No TI Transcoding",
                        "Type": "Movie",
                        "RunTimeTicks": 36_000_000_000_i64,
                        "Container": "mkv"
                    },
                    "PlayState": {
                        "PositionTicks": 6_000_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcoding"
                    }
                },
                // 7. Jellyfin "Transcode" with NO TranscodingInfo -> pins round-4 is_video_direct=false default
                {
                    "Id": "jf-transcode-no-ti",
                    "ServerId": "srv-jf-c15",
                    "UserId": "u7",
                    "UserName": "grace",
                    "Client": "Jellyfin Web",
                    "DeviceName": "Edge",
                    "RemoteEndPoint": "10.0.0.16",
                    "NowPlayingItem": {
                        "Id": "it-no-ti-2",
                        "Name": "No TI Transcode",
                        "Type": "Movie",
                        "RunTimeTicks": 36_000_000_000_i64,
                        "Container": "mkv",
                        "MediaStreams": [
                            { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080 }
                        ]
                    },
                    "PlayState": {
                        "PositionTicks": 6_000_000_000_i64,
                        "IsPaused": false,
                        "PlayMethod": "Transcode"
                    }
                }
            ]))
        }),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let sessions = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert_eq!(sessions.len(), 7);

    // 1. Remux -> DirectStream, empty hw_accel, keeps buffer-ahead (60% of 3000s - 1000s = 800s)
    assert_eq!(sessions[0].play_method, "DirectStream");
    assert_eq!(sessions[0].hw_accel, "");
    assert!(sessions[0].is_video_direct);
    assert!(sessions[0].is_audio_direct);
    assert_eq!(sessions[0].buffered_secs, Some(800));

    // 2. Audio transcode -> Transcode, audio-only, is_video_direct=true, VAAPI ignored
    assert_eq!(sessions[1].play_method, "Transcode");
    assert_eq!(sessions[1].hw_accel, "audio-only");
    assert!(sessions[1].is_video_direct);

    // 3. AudioBook transcode -> Transcode, audio-only, is_video_direct=true, NVENC ignored
    assert_eq!(sessions[2].play_method, "Transcode");
    assert_eq!(sessions[2].hw_accel, "audio-only");
    assert!(sessions[2].is_video_direct);

    // 4. MusicVideo without video -> Transcode, audio-only, is_video_direct=true
    assert_eq!(sessions[3].play_method, "Transcode");
    assert_eq!(sessions[3].hw_accel, "audio-only");
    assert!(sessions[3].is_video_direct);

    // 5. MusicVideo with video -> Transcode, NVENC, is_video_direct=false
    assert_eq!(sessions[4].play_method, "Transcode");
    assert_eq!(sessions[4].hw_accel, "NVENC");
    assert!(!sessions[4].is_video_direct);

    // 6. "Transcoding" without TranscodingInfo -> normalized Transcode, is_video_direct=false, hw_accel=""
    assert_eq!(sessions[5].play_method, "Transcode");
    assert!(!sessions[5].is_video_direct);
    assert_eq!(sessions[5].hw_accel, "");

    // 7. "Transcode" without TranscodingInfo -> Transcode, is_video_direct=false, hw_accel=""
    assert_eq!(sessions[6].play_method, "Transcode");
    assert!(!sessions[6].is_video_direct);
    assert_eq!(sessions[6].hw_accel, "");

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_round6_audio_no_ti_monitor_sparse_movie_and_plex_track_container() {
    use crate::streaming_emby::{normalize_emby_session, EmbySessionRaw};

    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("round6_backend_touchups");

    let app = axum::Router::new()
        .route(
            "/Sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!([
                    // 1. FC5-F1 / NC5-2: Jellyfin Audio Transcode without TranscodingInfo
                    {
                        "Id": "jf-audio-no-ti",
                        "ServerId": "srv-jf-r6",
                        "UserId": "u1",
                        "UserName": "alice",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.10",
                        "NowPlayingItem": {
                            "Id": "it-audio-no-ti",
                            "Name": "Track Without TI",
                            "Type": "Audio",
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "flac",
                            "MediaStreams": [
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-audio-no-ti"
                        }
                    },
                    // 2. NC5-3 / OC5-4: Metadata-sparse Movie with Width/Height, no MediaStreams/VideoCodec
                    {
                        "Id": "jf-sparse-movie",
                        "ServerId": "srv-jf-r6",
                        "UserId": "u2",
                        "UserName": "bob",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Firefox",
                        "RemoteEndPoint": "10.0.0.11",
                        "NowPlayingItem": {
                            "Id": "it-sparse-movie",
                            "Name": "Sparse Movie",
                            "Type": "Movie",
                            "Width": 1920,
                            "Height": 1080,
                            "RunTimeTicks": 36_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 6_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "vaapi"
                        }
                    },
                    // 3. NC5-3: Metadata-sparse Movie with 0x0 and no audio codec stays Transcode with HW engine
                    {
                        "Id": "jf-sparse-no-audio",
                        "ServerId": "srv-jf-r6",
                        "UserId": "u3",
                        "UserName": "carol",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Safari",
                        "RemoteEndPoint": "10.0.0.12",
                        "NowPlayingItem": {
                            "Id": "it-sparse-no-audio",
                            "Name": "Sparse Movie No Audio",
                            "Type": "Movie",
                            "RunTimeTicks": 36_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 6_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "HardwareAccelerationType": "vaapi"
                        }
                    },
                    // 4. OC5-4: Audio item with IsAudioDirect=true remuxes to DirectStream
                    {
                        "Id": "jf-audio-remux",
                        "ServerId": "srv-jf-r6",
                        "UserId": "u4",
                        "UserName": "dan",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.13",
                        "NowPlayingItem": {
                            "Id": "it-audio-remux",
                            "Name": "Audio Container Remux",
                            "Type": "Audio",
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "m4a",
                            "MediaStreams": [
                                { "Type": "Audio", "Codec": "aac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode"
                        },
                        "TranscodingInfo": {
                            "Container": "mp4",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "vaapi"
                        }
                    }
                ]))
            }),
        )
        .route(
            "/status/sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "MediaContainer": {
                        "Metadata": [
                            // OC5-1: Plex track with empty container stays empty (not "MKV")
                            {
                                "ratingKey": "6001",
                                "title": "Ambient Track",
                                "type": "track",
                                "duration": 240000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-track-empty", "location": "lan", "bandwidth": 320 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.20", "state": "playing" },
                                "User": { "id": "pu1", "title": "alice" },
                                "Media": [{ "audioCodec": "mp3", "audioChannels": 2 }]
                            },
                            // OC5-1: Plex type="audio" with empty container also stays empty
                            {
                                "ratingKey": "6002",
                                "title": "Audio Stream",
                                "type": "audio",
                                "duration": 240000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-audio-empty", "location": "lan", "bandwidth": 320 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.21", "state": "playing" },
                                "User": { "id": "pu2", "title": "bob" },
                                "Media": [{ "audioCodec": "aac", "audioChannels": 2 }]
                            },
                            // Plex track with explicit container keeps it
                            {
                                "ratingKey": "6003",
                                "title": "FLAC Track",
                                "type": "track",
                                "duration": 240000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-track-flac", "location": "lan", "bandwidth": 1200 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.22", "state": "playing" },
                                "User": { "id": "pu3", "title": "carol" },
                                "Media": [{ "container": "flac", "audioCodec": "flac", "audioChannels": 2 }]
                            },
                            // Plex movie with empty container still defaults to MKV
                            {
                                "ratingKey": "6004",
                                "title": "Movie No Container",
                                "type": "movie",
                                "duration": 3600000,
                                "viewOffset": 600000,
                                "Session": { "id": "px-movie-empty", "location": "lan", "bandwidth": 8000 },
                                "Player": { "product": "Plex Web", "device": "Chrome", "address": "10.0.0.23", "state": "playing" },
                                "User": { "id": "pu4", "title": "dan" },
                                "Media": [{ "videoCodec": "h264", "videoResolution": "1080", "audioCodec": "aac", "audioChannels": 2 }]
                            }
                        ]
                    }
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let jf_sessions = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert_eq!(jf_sessions.len(), 4);

    // 1. Jellyfin Audio Transcode without TranscodingInfo: is_audio_direct=false and persists as Transcode / audio-only
    assert_eq!(jf_sessions[0].play_method, "Transcode");
    assert_eq!(jf_sessions[0].hw_accel, "audio-only");
    assert!(jf_sessions[0].is_video_direct);
    assert!(!jf_sessions[0].is_audio_direct);

    // Emby Audio Transcode without TranscodingInfo: same contract
    let emby_audio_no_ti_raw: EmbySessionRaw = serde_json::from_value(serde_json::json!({
        "Id": "em-audio-no-ti",
        "ServerId": "srv-em-r6",
        "UserId": "eu1",
        "UserName": "alice",
        "NowPlayingItem": {
            "Id": "it-em-audio-no-ti",
            "Name": "Emby Track Without TI",
            "Type": "Audio",
            "RunTimeTicks": 2_400_000_000_i64,
            "Container": "flac",
            "MediaStreams": [
                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
            ]
        },
        "PlayState": {
            "PositionTicks": 600_000_000_i64,
            "IsPaused": false,
            "PlayMethod": "Transcode",
            "PlaySessionId": "ps-em-audio-no-ti"
        }
    }))
    .unwrap();
    let emby_audio_no_ti =
        normalize_emby_session(emby_audio_no_ti_raw, "Emby", Some("srv-em-r6"), None)
            .unwrap()
            .unwrap();
    assert_eq!(emby_audio_no_ti.play_method, "Transcode");
    assert_eq!(emby_audio_no_ti.hw_accel, "audio-only");
    assert!(emby_audio_no_ti.is_video_direct);
    assert!(!emby_audio_no_ti.is_audio_direct);

    // Run both Audio-without-TI sessions through monitor snapshot persistence (FC5-F1 / NC5-2)
    record_live_sessions_snapshot("jellyfin", std::slice::from_ref(&jf_sessions[0]), 15);
    record_live_sessions_snapshot("emby", std::slice::from_ref(&emby_audio_no_ti), 15);

    let jf_key = format_observed_session_key(
        "jellyfin",
        "",
        "jf-audio-no-ti",
        "ps-jf-audio-no-ti",
        "it-audio-no-ti",
        1,
    );
    let em_key = format_observed_session_key(
        "emby",
        "",
        "em-audio-no-ti",
        "ps-em-audio-no-ti",
        "it-em-audio-no-ti",
        1,
    );
    {
        let conn = af_db::get_conn().unwrap();
        let (jf_pm, jf_hw): (String, String) = conn
            .query_row(
                "SELECT play_method, hw_accel FROM streaming_history WHERE session_key = ?1",
                params![jf_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let (em_pm, em_hw): (String, String) = conn
            .query_row(
                "SELECT play_method, hw_accel FROM streaming_history WHERE session_key = ?1",
                params![em_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(jf_pm, "Transcode");
        assert_eq!(jf_hw, "audio-only");
        assert_eq!(em_pm, "Transcode");
        assert_eq!(em_hw, "audio-only");

        let (jf_tc, jf_ds): (i32, i32) = conn
            .query_row(
                "SELECT transcode_count, direct_stream_count FROM streaming_bandwidth_samples WHERE provider = 'jellyfin' ORDER BY id DESC LIMIT 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((jf_tc, jf_ds), (1, 0));
    }

    // 2. Sparse Movie with Width/Height and no MediaStreams/VideoCodec -> Transcode with VAAPI
    assert_eq!(jf_sessions[1].play_method, "Transcode");
    assert_eq!(jf_sessions[1].hw_accel, "VAAPI");
    assert!(!jf_sessions[1].is_video_direct);
    assert_eq!(jf_sessions[1].video_resolution, "1080p FHD");

    // 3. Sparse Movie with 0x0 and no audio codec -> Transcode with VAAPI
    assert_eq!(jf_sessions[2].play_method, "Transcode");
    assert_eq!(jf_sessions[2].hw_accel, "VAAPI");
    assert!(!jf_sessions[2].is_video_direct);

    // 4. Audio item with IsAudioDirect=true -> DirectStream with empty hw_accel
    assert_eq!(jf_sessions[3].play_method, "DirectStream");
    assert_eq!(jf_sessions[3].hw_accel, "");
    assert!(jf_sessions[3].is_video_direct);
    assert!(jf_sessions[3].is_audio_direct);

    // 5. Plex container & video_range defaults for track/audio/podcast (OC5-1, NC6-2)
    let plex_sessions = fetch_plex_live_sessions("Plex", &base_url, "tok", None)
        .await
        .unwrap();
    assert_eq!(plex_sessions.len(), 4);
    assert_eq!(plex_sessions[0].item_type, "Audio");
    assert_eq!(plex_sessions[0].container, "");
    assert_eq!(plex_sessions[0].video_range, "");
    assert_eq!(plex_sessions[1].item_type, "Audio");
    assert_eq!(plex_sessions[1].container, "");
    assert_eq!(plex_sessions[1].video_range, "");
    assert_eq!(plex_sessions[2].item_type, "Audio");
    assert_eq!(plex_sessions[2].container, "FLAC");
    assert_eq!(plex_sessions[2].video_range, "");
    assert_eq!(plex_sessions[3].item_type, "Movie");
    assert_eq!(plex_sessions[3].container, "MKV");
    assert_eq!(plex_sessions[3].video_range, "SDR");

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_round7_plex_audio_and_cover_art_mjpeg_streams_persist_audio_only() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("round7_contract17_nc6_2");

    let app = axum::Router::new()
        .route(
            "/Sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!([
                    // 1. Audio item with MJPEG cover-art "Video" stream + EmbeddedImage PNG, transcoded
                    {
                        "Id": "jf-audio-mjpeg",
                        "ServerId": "srv-jf-r7",
                        "UserId": "u1",
                        "UserName": "alice",
                        "Client": "Finamp",
                        "DeviceName": "Pixel",
                        "RemoteEndPoint": "10.0.0.10",
                        "NowPlayingItem": {
                            "Id": "it-audio-mjpeg",
                            "Name": "Album Art Track",
                            "Type": "Audio",
                            "Width": 600,
                            "Height": 600,
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "flac",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "mjpeg", "Width": 600, "Height": 600, "RealFrameRate": 90000.0 },
                                { "Type": "EmbeddedImage", "Codec": "png", "Width": 600, "Height": 600 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-audio-mjpeg"
                        },
                        "TranscodingInfo": {
                            "Container": "mp3",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "AudioCodec": "mp3",
                            "HardwareAccelerationType": "vaapi"
                        }
                    },
                    // 2. MusicVideo with MJPEG cover-art stream BEFORE real HEVC video stream
                    {
                        "Id": "jf-mv-art-plus-hevc",
                        "ServerId": "srv-jf-r7",
                        "UserId": "u2",
                        "UserName": "bob",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.11",
                        "NowPlayingItem": {
                            "Id": "it-mv-art-hevc",
                            "Name": "Concert With Cover",
                            "Type": "MusicVideo",
                            "RunTimeTicks": 3_000_000_000_i64,
                            "Container": "mkv",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "mjpeg", "Width": 500, "Height": 500 },
                                { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 500_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-mv-art-hevc"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "VideoCodec": "h264",
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    }
                ]))
            }),
        )
        .route(
            "/status/sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "MediaContainer": {
                        "Metadata": [
                            // Plex podcast: Audio, empty video_range, empty container
                            {
                                "ratingKey": "7001",
                                "title": "Tech Podcast Ep 1",
                                "type": "podcast",
                                "duration": 1800000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-podcast", "location": "lan", "bandwidth": 128 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.20", "state": "playing" },
                                "User": { "id": "pu1", "title": "alice" },
                                "Media": [{ "audioCodec": "mp3", "audioChannels": 1 }]
                            },
                            // Plex track with mjpeg cover-art streamType 1 stays video_range="" and video_codec=""
                            {
                                "ratingKey": "7002",
                                "title": "Track With Cover Stream",
                                "type": "track",
                                "duration": 240000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-track-mjpeg", "location": "lan", "bandwidth": 320 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.21", "state": "playing" },
                                "User": { "id": "pu2", "title": "bob" },
                                "Media": [{
                                    "audioCodec": "flac",
                                    "audioChannels": 2,
                                    "Part": [{
                                        "Stream": [
                                            { "streamType": 1, "codec": "mjpeg" },
                                            { "streamType": 2, "codec": "flac", "channels": 2 }
                                        ]
                                    }]
                                }]
                            },
                            // Plex episode with streamType 1 (no Media-level videoCodec/videoResolution) defaults video_range to "SDR"
                            {
                                "ratingKey": "7003",
                                "title": "Pilot",
                                "type": "episode",
                                "duration": 2700000,
                                "viewOffset": 300000,
                                "Session": { "id": "px-ep-stream1", "location": "lan", "bandwidth": 4000 },
                                "Player": { "product": "Plex Web", "device": "Chrome", "address": "10.0.0.22", "state": "playing" },
                                "User": { "id": "pu3", "title": "carol" },
                                "Media": [{
                                    "container": "mkv",
                                    "Part": [{
                                        "Stream": [
                                            { "streamType": 1, "codec": "h264" },
                                            { "streamType": 2, "codec": "aac", "channels": 2 }
                                        ]
                                    }]
                                }]
                            }
                        ]
                    }
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let jf_sessions = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert_eq!(jf_sessions.len(), 2);

    // 1. Audio with mjpeg cover-art stream: no video fields, audio-only transcode
    assert_eq!(jf_sessions[0].item_type, "Audio");
    assert_eq!(jf_sessions[0].video_codec, "");
    assert_eq!(jf_sessions[0].video_resolution, "");
    assert_eq!(jf_sessions[0].video_framerate, 0.0);
    assert_eq!(jf_sessions[0].play_method, "Transcode");
    assert_eq!(jf_sessions[0].hw_accel, "audio-only");
    assert!(jf_sessions[0].is_video_direct);

    // 2. MusicVideo with mjpeg before HEVC: skips mjpeg, extracts HEVC/1080p and keeps NVENC
    assert_eq!(jf_sessions[1].item_type, "Audio");
    assert_eq!(jf_sessions[1].video_codec, "HEVC");
    assert_eq!(jf_sessions[1].video_resolution, "1080p FHD");
    assert_eq!(jf_sessions[1].play_method, "Transcode");
    assert_eq!(jf_sessions[1].hw_accel, "NVENC");
    assert!(!jf_sessions[1].is_video_direct);

    // Persist through monitor snapshot and verify DB rows
    record_live_sessions_snapshot("jellyfin", &jf_sessions, 15);
    let mjpeg_key = format_observed_session_key(
        "jellyfin",
        "",
        "jf-audio-mjpeg",
        "ps-jf-audio-mjpeg",
        "it-audio-mjpeg",
        1,
    );
    let mv_key = format_observed_session_key(
        "jellyfin",
        "",
        "jf-mv-art-plus-hevc",
        "ps-jf-mv-art-hevc",
        "it-mv-art-hevc",
        1,
    );
    {
        let conn = af_db::get_conn().unwrap();
        let (pm0, hw0, vc0): (String, String, String) = conn
            .query_row(
                "SELECT play_method, hw_accel, video_codec FROM streaming_history WHERE session_key = ?1",
                params![mjpeg_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (pm0.as_str(), hw0.as_str(), vc0.as_str()),
            ("Transcode", "audio-only", "")
        );

        let (pm1, hw1, vc1): (String, String, String) = conn
            .query_row(
                "SELECT play_method, hw_accel, video_codec FROM streaming_history WHERE session_key = ?1",
                params![mv_key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (pm1.as_str(), hw1.as_str(), vc1.as_str()),
            ("Transcode", "NVENC", "HEVC")
        );
    }

    // Plex podcast, track with mjpeg cover stream, and episode with streamType 1
    let plex_sessions = fetch_plex_live_sessions("Plex", &base_url, "tok", None)
        .await
        .unwrap();
    assert_eq!(plex_sessions.len(), 3);
    assert_eq!(plex_sessions[0].item_type, "Audio");
    assert_eq!(plex_sessions[0].container, "");
    assert_eq!(plex_sessions[0].video_range, "");

    assert_eq!(plex_sessions[1].item_type, "Audio");
    assert_eq!(plex_sessions[1].container, "");
    assert_eq!(plex_sessions[1].video_codec, "");
    assert_eq!(plex_sessions[1].video_range, "");

    assert_eq!(plex_sessions[2].item_type, "Episode");
    assert_eq!(plex_sessions[2].video_codec, "H264");
    assert_eq!(plex_sessions[2].video_range, "SDR");

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_round8_mjpeg_video_and_contract17_parity() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("round8_mjpeg_contract17");

    let app = axum::Router::new()
        .route(
            "/Sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!([
                    // 1. OC7-1 / FC7-1: Jellyfin Video item whose only Video stream is mjpeg keeps MJPEG, fps, res, bitrate
                    {
                        "Id": "jf-mjpeg-video",
                        "ServerId": "srv-jf-r8",
                        "UserId": "u1",
                        "UserName": "alice",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.10",
                        "NowPlayingItem": {
                            "Id": "it-mjpeg-video",
                            "Name": "Digicam Clip",
                            "Type": "Video",
                            "RunTimeTicks": 1_200_000_000_i64,
                            "Container": "avi",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "mjpeg", "Width": 1280, "Height": 720, "RealFrameRate": 29.97, "BitRate": 8_000_000 },
                                { "Type": "Audio", "Codec": "pcm_s16le", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 100_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "DirectPlay",
                            "PlaySessionId": "ps-jf-mjpeg-video"
                        }
                    },
                    // 2. NC7-2: Sparse Movie + aac + nvenc (0x0, IsAudioDirect=true) keeps Transcode + NVENC
                    {
                        "Id": "jf-sparse-movie-aac",
                        "ServerId": "srv-jf-r8",
                        "UserId": "u2",
                        "UserName": "bob",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.11",
                        "NowPlayingItem": {
                            "Id": "it-sparse-movie-aac",
                            "Name": "Sparse Movie With AAC",
                            "Type": "Movie",
                            "RunTimeTicks": 54_000_000_000_i64,
                            "Container": "mkv"
                        },
                        "PlayState": {
                            "PositionTicks": 6_000_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-sparse-movie-aac"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": true,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    },
                    // 3. NC7-1 / FC7-3 / OC7-3: Audio-like MusicVideo with resolution only persists "audio-only"
                    {
                        "Id": "jf-mv-res-only",
                        "ServerId": "srv-jf-r8",
                        "UserId": "u3",
                        "UserName": "carol",
                        "Client": "Finamp",
                        "DeviceName": "Pixel",
                        "RemoteEndPoint": "10.0.0.12",
                        "NowPlayingItem": {
                            "Id": "it-mv-res-only",
                            "Name": "MusicVideo Cover Dims Only",
                            "Type": "MusicVideo",
                            "Width": 600,
                            "Height": 600,
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "flac",
                            "MediaStreams": [
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-mv-res-only"
                        },
                        "TranscodingInfo": {
                            "Container": "aac",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    },
                    // 4. FC7-4: Raw Audio with real HEVC video stream keeps video and NVENC
                    {
                        "Id": "jf-raw-audio-hevc",
                        "ServerId": "srv-jf-r8",
                        "UserId": "u4",
                        "UserName": "dan",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Firefox",
                        "RemoteEndPoint": "10.0.0.13",
                        "NowPlayingItem": {
                            "Id": "it-raw-audio-hevc",
                            "Name": "Audio Container With Real Video",
                            "Type": "Audio",
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "mkv",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080, "RealFrameRate": 24.0 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-raw-audio-hevc"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "VideoCodec": "h264",
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    },
                    // 5. Empty item type with mjpeg + 600x600 is audio-only
                    {
                        "Id": "jf-empty-mjpeg",
                        "ServerId": "srv-jf-r8",
                        "UserId": "u5",
                        "UserName": "erin",
                        "Client": "Finamp",
                        "DeviceName": "Pixel",
                        "RemoteEndPoint": "10.0.0.14",
                        "NowPlayingItem": {
                            "Id": "it-empty-mjpeg",
                            "Name": "Unknown Type Cover Art",
                            "Type": "",
                            "Width": 600,
                            "Height": 600,
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "flac",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "mjpeg", "Width": 600, "Height": 600, "RealFrameRate": 90000.0 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-empty-mjpeg"
                        },
                        "TranscodingInfo": {
                            "Container": "mp3",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "AudioCodec": "mp3",
                            "HardwareAccelerationType": "nvenc"
                        }
                    },
                    // 6. Empty item type with fps only has video and keeps NVENC
                    {
                        "Id": "jf-empty-fps-only",
                        "ServerId": "srv-jf-r8",
                        "UserId": "u6",
                        "UserName": "frank",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.15",
                        "NowPlayingItem": {
                            "Id": "it-empty-fps-only",
                            "Name": "Unknown Type Fps Only",
                            "Type": "",
                            "RunTimeTicks": 3_600_000_000_i64,
                            "Container": "mkv",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "", "RealFrameRate": 24.0 },
                                { "Type": "Audio", "Codec": "aac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-jf-empty-fps-only"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    }
                ]))
            }),
        )
        .route(
            "/status/sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "MediaContainer": {
                        "Metadata": [
                            // 1. OC7-1 / FC7-1: Plex movie with videoCodec "mjpeg" keeps MJPEG
                            {
                                "ratingKey": "8001",
                                "title": "Home Digicam Movie",
                                "type": "movie",
                                "duration": 1800000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-mjpeg-movie", "location": "lan", "bandwidth": 8000 },
                                "Player": { "product": "Plex Web", "device": "Chrome", "address": "10.0.0.20", "state": "playing" },
                                "User": { "id": "pu1", "title": "alice" },
                                "Media": [{
                                    "container": "avi",
                                    "videoCodec": "mjpeg",
                                    "videoResolution": "720",
                                    "audioCodec": "aac",
                                    "audioChannels": 2,
                                    "Part": [{
                                        "Stream": [
                                            { "streamType": 1, "codec": "mjpeg" },
                                            { "streamType": 2, "codec": "aac", "channels": 2 }
                                        ]
                                    }]
                                }]
                            },
                            // 2. Plex movie with mjpeg poster stream + real hevc stream skips mjpeg and picks HEVC
                            {
                                "ratingKey": "8002",
                                "title": "Movie With Poster Stream",
                                "type": "movie",
                                "duration": 3600000,
                                "viewOffset": 120000,
                                "Session": { "id": "px-movie-poster-hevc", "location": "lan", "bandwidth": 12000 },
                                "Player": { "product": "Plex Web", "device": "Chrome", "address": "10.0.0.21", "state": "playing" },
                                "User": { "id": "pu2", "title": "bob" },
                                "Media": [{
                                    "container": "mkv",
                                    "videoCodec": "mjpeg",
                                    "videoResolution": "1080",
                                    "Part": [{
                                        "Stream": [
                                            { "streamType": 1, "codec": "mjpeg" },
                                            { "streamType": 1, "codec": "hevc" },
                                            { "streamType": 2, "codec": "aac", "channels": 2 }
                                        ]
                                    }]
                                }]
                            },
                            // 3. FC7-7 / NC7-1: Plex track with cover-art videoResolution + image target videoCodec
                            {
                                "ratingKey": "8003",
                                "title": "Track With Cover Res And Image Target",
                                "type": "track",
                                "duration": 240000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-track-fc77", "location": "lan", "bandwidth": 320 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.22", "state": "playing" },
                                "User": { "id": "pu3", "title": "carol" },
                                "Media": [{
                                    "videoCodec": "mjpeg",
                                    "videoResolution": "480",
                                    "audioCodec": "flac",
                                    "audioChannels": 2
                                }],
                                "TranscodeSession": {
                                    "key": "ts-fc77",
                                    "videoDecision": "copy",
                                    "audioDecision": "transcode",
                                    "container": "mp3",
                                    "videoCodec": "mjpeg",
                                    "audioCodec": "mp3"
                                }
                            }
                        ]
                    }
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    let jf = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert_eq!(jf.len(), 6);

    // 1. Jellyfin Video with sole mjpeg stream keeps MJPEG, fps, resolution, bitrate
    assert_eq!(jf[0].item_type, "Video");
    assert_eq!(jf[0].video_codec, "MJPEG");
    assert_eq!(jf[0].video_resolution, "720p HD");
    assert_eq!(jf[0].video_framerate, 29.97);
    assert_eq!(jf[0].bitrate_bps, 8_000_000);

    // 2. Sparse Movie + aac + nvenc keeps Transcode + NVENC + !is_video_direct
    assert_eq!(jf[1].item_type, "Movie");
    assert_eq!(jf[1].play_method, "Transcode");
    assert_eq!(jf[1].hw_accel, "NVENC");
    assert!(!jf[1].is_video_direct);

    // 3. MusicVideo with resolution only -> audio-only, cleared cover-art resolution
    assert_eq!(jf[2].item_type, "Audio");
    assert_eq!(jf[2].video_resolution, "");
    assert_eq!(jf[2].play_method, "Transcode");
    assert_eq!(jf[2].hw_accel, "audio-only");
    assert!(jf[2].is_video_direct);

    // 4. Raw Audio with real HEVC stream keeps video & NVENC
    assert_eq!(jf[3].item_type, "Audio");
    assert_eq!(jf[3].video_codec, "HEVC");
    assert_eq!(jf[3].video_resolution, "1080p FHD");
    assert_eq!(jf[3].play_method, "Transcode");
    assert_eq!(jf[3].hw_accel, "NVENC");
    assert!(!jf[3].is_video_direct);

    // 5. Empty type with mjpeg + 600x600 is audio-only and clears cover-art fields
    assert_eq!(jf[4].item_type, "");
    assert_eq!(jf[4].video_codec, "");
    assert_eq!(jf[4].video_resolution, "");
    assert_eq!(jf[4].video_framerate, 0.0);
    assert_eq!(jf[4].play_method, "Transcode");
    assert_eq!(jf[4].hw_accel, "audio-only");
    assert!(jf[4].is_video_direct);

    // 6. Empty type with fps only keeps video & NVENC
    assert_eq!(jf[5].item_type, "");
    assert_eq!(jf[5].video_framerate, 24.0);
    assert_eq!(jf[5].play_method, "Transcode");
    assert_eq!(jf[5].hw_accel, "NVENC");
    assert!(!jf[5].is_video_direct);

    // Persist through monitor snapshot and verify DB rows match Contract 17
    record_live_sessions_snapshot("jellyfin", &jf, 15);
    {
        let conn = af_db::get_conn().unwrap();
        let row = |sid: &str, psid: &str, iid: &str| -> (String, String, String) {
            let key = format_observed_session_key("jellyfin", "", sid, psid, iid, 1);
            conn.query_row(
                "SELECT play_method, hw_accel, video_codec FROM streaming_history WHERE session_key = ?1",
                params![key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        assert_eq!(
            row("jf-mjpeg-video", "ps-jf-mjpeg-video", "it-mjpeg-video"),
            ("DirectPlay".into(), "".into(), "MJPEG".into())
        );
        assert_eq!(
            row(
                "jf-sparse-movie-aac",
                "ps-jf-sparse-movie-aac",
                "it-sparse-movie-aac"
            ),
            ("Transcode".into(), "NVENC".into(), "".into())
        );
        assert_eq!(
            row("jf-mv-res-only", "ps-jf-mv-res-only", "it-mv-res-only"),
            ("Transcode".into(), "audio-only".into(), "".into())
        );
        assert_eq!(
            row(
                "jf-raw-audio-hevc",
                "ps-jf-raw-audio-hevc",
                "it-raw-audio-hevc"
            ),
            ("Transcode".into(), "NVENC".into(), "HEVC".into())
        );
        assert_eq!(
            row("jf-empty-mjpeg", "ps-jf-empty-mjpeg", "it-empty-mjpeg"),
            ("Transcode".into(), "audio-only".into(), "".into())
        );
        assert_eq!(
            row(
                "jf-empty-fps-only",
                "ps-jf-empty-fps-only",
                "it-empty-fps-only"
            ),
            ("Transcode".into(), "NVENC".into(), "".into())
        );
    }

    // Plex cases
    let plex = fetch_plex_live_sessions("Plex", &base_url, "tok", None)
        .await
        .unwrap();
    assert_eq!(plex.len(), 3);

    // 1. Plex movie with videoCodec "mjpeg" keeps MJPEG
    assert_eq!(plex[0].item_type, "Movie");
    assert_eq!(plex[0].video_codec, "MJPEG");
    assert_eq!(plex[0].video_resolution, "720p");
    assert_eq!(plex[0].video_range, "SDR");

    // 2. Plex movie with mjpeg poster + hevc keeps HEVC
    assert_eq!(plex[1].item_type, "Movie");
    assert_eq!(plex[1].video_codec, "HEVC");

    // 3. Plex track with cover-art videoResolution + image target videoCodec
    assert_eq!(plex[2].item_type, "Audio");
    assert_eq!(plex[2].video_codec, "");
    assert_eq!(plex[2].target_video_codec, "");
    assert_eq!(plex[2].video_resolution, "");
    assert_eq!(plex[2].video_range, "");
    assert_eq!(plex[2].play_method, "Transcode");
    assert_eq!(plex[2].hw_accel, "audio-only");

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn test_round9_empty_codec_streams_no_ti_and_jellyfin_summary_sync_parity() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let db_path = init_isolated_streaming_db("round9_backend_tidy");

    let app = axum::Router::new()
        .route(
            "/System/Info/Public",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "Id": "srv-jf-r9",
                    "ServerName": "Jellyfin R9",
                    "Version": "10.10.0"
                }))
            }),
        )
        .route(
            "/Users",
            axum::routing::get(|| async {
                Json(serde_json::json!([{ "Id": "u-r9", "Name": "alice" }]))
            }),
        )
        .route(
            "/Users/u-r9/Items",
            axum::routing::get(
                |axum::extract::Query(params): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| async move {
                    if params.get("Filters").map(String::as_str) == Some("IsPlayed") {
                        Json(serde_json::json!({
                            "TotalRecordCount": 4,
                            "Items": [
                                // 1. Movie whose only Video stream is mjpeg keeps MJPEG, resolution, bitrate
                                {
                                    "Id": "hist-mjpeg-movie",
                                    "Name": "Digicam Movie",
                                    "Type": "Movie",
                                    "RunTimeTicks": 1_200_000_000_i64,
                                    "Container": "avi",
                                    "MediaStreams": [
                                        { "Type": "Video", "Codec": "mjpeg", "Width": 1280, "Height": 720, "RealFrameRate": 29.97, "BitRate": 8_000_000 },
                                        { "Type": "Audio", "Codec": "pcm_s16le", "Channels": 2, "IsDefault": true }
                                    ],
                                    "UserData": {
                                        "Played": true,
                                        "LastPlayedDate": "2026-10-20T12:00:00Z"
                                    }
                                },
                                // 2. Audio item with mjpeg stream + item Width/Height 600 persists empty codec and no resolution
                                {
                                    "Id": "hist-audio-cover",
                                    "Name": "Album Track",
                                    "Type": "Audio",
                                    "Width": 600,
                                    "Height": 600,
                                    "RunTimeTicks": 2_400_000_000_i64,
                                    "Container": "flac",
                                    "MediaStreams": [
                                        { "Type": "Video", "Codec": "mjpeg", "Width": 600, "Height": 600 },
                                        { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                                    ],
                                    "UserData": {
                                        "Played": true,
                                        "LastPlayedDate": "2026-10-20T12:05:00Z"
                                    }
                                },
                                // 3. Movie with mjpeg poster before an HEVC stream persists HEVC
                                {
                                    "Id": "hist-movie-poster-hevc",
                                    "Name": "Poster Before HEVC",
                                    "Type": "Movie",
                                    "RunTimeTicks": 7_200_000_000_i64,
                                    "Container": "mkv",
                                    "MediaStreams": [
                                        { "Type": "Video", "Codec": "mjpeg", "Width": 600, "Height": 900 },
                                        { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080, "BitRate": 12_000_000 },
                                        { "Type": "Audio", "Codec": "eac3", "Channels": 6, "IsDefault": true }
                                    ],
                                    "UserData": {
                                        "Played": true,
                                        "LastPlayedDate": "2026-10-20T12:10:00Z"
                                    }
                                },
                                // 4. Empty-type item whose only video evidence is an mjpeg stream clears codec & resolution
                                {
                                    "Id": "hist-empty-mjpeg",
                                    "Name": "Empty Type Cover Art",
                                    "Type": "",
                                    "Width": 600,
                                    "Height": 600,
                                    "RunTimeTicks": 1_800_000_000_i64,
                                    "Container": "mp3",
                                    "MediaStreams": [
                                        { "Type": "Video", "Codec": "mjpeg", "Width": 600, "Height": 600 },
                                        { "Type": "Audio", "Codec": "mp3", "Channels": 2, "IsDefault": true }
                                    ],
                                    "UserData": {
                                        "Played": true,
                                        "LastPlayedDate": "2026-10-20T12:15:00Z"
                                    }
                                }
                            ]
                        }))
                    } else {
                        Json(serde_json::json!({
                            "TotalRecordCount": 0,
                            "Items": []
                        }))
                    }
                },
            ),
        )
        .route(
            "/Sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!([
                    // 1. NC8-2: Audio-like item with {Type: Video, Codec: ""} + cover-art dims + NVENC -> audio-only & dims cleared
                    {
                        "Id": "jf-r9-audio-empty-codec",
                        "ServerId": "srv-jf-r9",
                        "UserId": "u1",
                        "UserName": "alice",
                        "Client": "Finamp",
                        "DeviceName": "Pixel",
                        "RemoteEndPoint": "10.0.0.30",
                        "NowPlayingItem": {
                            "Id": "it-r9-audio-empty-codec",
                            "Name": "Audio Empty Video Codec",
                            "Type": "Audio",
                            "Width": 600,
                            "Height": 600,
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "flac",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "", "Width": 600, "Height": 600, "RealFrameRate": 90000.0, "VideoRange": "SDR" },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-r9-audio-empty-codec"
                        },
                        "TranscodingInfo": {
                            "Container": "aac",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    },
                    // 2. NC8-2: Empty-type item with {Type: Video, Codec: "", VideoRange: "SDR"} only (no dims, no fps) -> no-video
                    {
                        "Id": "jf-r9-empty-range-only",
                        "ServerId": "srv-jf-r9",
                        "UserId": "u2",
                        "UserName": "bob",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Chrome",
                        "RemoteEndPoint": "10.0.0.31",
                        "NowPlayingItem": {
                            "Id": "it-r9-empty-range-only",
                            "Name": "Empty Type Range Only",
                            "Type": "",
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "mkv",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "", "VideoRange": "SDR" },
                                { "Type": "Audio", "Codec": "aac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-r9-empty-range-only"
                        },
                        "TranscodingInfo": {
                            "Container": "ts",
                            "IsVideoDirect": false,
                            "IsAudioDirect": false,
                            "AudioCodec": "aac",
                            "HardwareAccelerationType": "nvenc"
                        }
                    },
                    // 3. NC8-3: No-TranscodingInfo Transcode: empty type with mjpeg + 600x600 -> audio-only
                    {
                        "Id": "jf-r9-no-ti-empty-mjpeg",
                        "ServerId": "srv-jf-r9",
                        "UserId": "u3",
                        "UserName": "carol",
                        "Client": "Finamp",
                        "DeviceName": "Pixel",
                        "RemoteEndPoint": "10.0.0.32",
                        "NowPlayingItem": {
                            "Id": "it-r9-no-ti-empty-mjpeg",
                            "Name": "No TI Empty MJPEG",
                            "Type": "",
                            "Width": 600,
                            "Height": 600,
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "flac",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "mjpeg", "Width": 600, "Height": 600, "RealFrameRate": 90000.0 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-r9-no-ti-empty-mjpeg"
                        }
                    },
                    // 4. NC8-3: No-TranscodingInfo Transcode: raw Audio with HEVC -> keeps video
                    {
                        "Id": "jf-r9-no-ti-audio-hevc",
                        "ServerId": "srv-jf-r9",
                        "UserId": "u4",
                        "UserName": "dan",
                        "Client": "Jellyfin Web",
                        "DeviceName": "Firefox",
                        "RemoteEndPoint": "10.0.0.33",
                        "NowPlayingItem": {
                            "Id": "it-r9-no-ti-audio-hevc",
                            "Name": "No TI Audio With HEVC",
                            "Type": "Audio",
                            "RunTimeTicks": 2_400_000_000_i64,
                            "Container": "mkv",
                            "MediaStreams": [
                                { "Type": "Video", "Codec": "hevc", "Width": 1920, "Height": 1080, "RealFrameRate": 24.0 },
                                { "Type": "Audio", "Codec": "flac", "Channels": 2, "IsDefault": true }
                            ]
                        },
                        "PlayState": {
                            "PositionTicks": 600_000_000_i64,
                            "IsPaused": false,
                            "PlayMethod": "Transcode",
                            "PlaySessionId": "ps-r9-no-ti-audio-hevc"
                        }
                    }
                ]))
            }),
        )
        .route(
            "/status/sessions",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "MediaContainer": {
                        "Metadata": [
                            // Plex audio track with empty-codec streamType == 1 + cover-art videoResolution -> cleared
                            {
                                "ratingKey": "9001",
                                "title": "Track With Empty Codec Video Stream",
                                "type": "track",
                                "duration": 240000,
                                "viewOffset": 60000,
                                "Session": { "id": "px-r9-track-empty-codec", "location": "lan", "bandwidth": 320 },
                                "Player": { "product": "Plexamp", "device": "iPhone", "address": "10.0.0.40", "state": "playing" },
                                "User": { "id": "pu1", "title": "alice" },
                                "Media": [{
                                    "videoResolution": "480",
                                    "audioCodec": "flac",
                                    "audioChannels": 2,
                                    "Part": [{
                                        "Stream": [
                                            { "streamType": 1, "codec": "" },
                                            { "streamType": 2, "codec": "flac", "channels": 2 }
                                        ]
                                    }]
                                }]
                            }
                        ]
                    }
                }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let base_url = format!("http://{addr}");

    // Live Jellyfin sessions
    let jf = fetch_jellyfin_live_sessions("Jellyfin", &base_url, "key")
        .await
        .unwrap();
    assert_eq!(jf.len(), 4);

    // 1. Audio-like with empty-codec Video stream + cover dims + NVENC -> audio-only & dims cleared
    assert_eq!(jf[0].item_type, "Audio");
    assert_eq!(jf[0].video_codec, "");
    assert_eq!(jf[0].video_resolution, "");
    assert_eq!(jf[0].video_framerate, 0.0);
    assert_eq!(jf[0].video_range, "");
    assert_eq!(jf[0].play_method, "Transcode");
    assert_eq!(jf[0].hw_accel, "audio-only");
    assert!(jf[0].is_video_direct);

    // 2. Empty-type with empty-codec Video stream + VideoRange "SDR" only -> audio-only
    assert_eq!(jf[1].item_type, "");
    assert_eq!(jf[1].video_codec, "");
    assert_eq!(jf[1].video_resolution, "");
    assert_eq!(jf[1].video_framerate, 0.0);
    assert_eq!(jf[1].play_method, "Transcode");
    assert_eq!(jf[1].hw_accel, "audio-only");
    assert!(jf[1].is_video_direct);

    // 3. No-TI Transcode: empty type with mjpeg + 600x600 -> audio-only & cleared cover-art fields
    assert_eq!(jf[2].item_type, "");
    assert_eq!(jf[2].video_codec, "");
    assert_eq!(jf[2].video_resolution, "");
    assert_eq!(jf[2].video_framerate, 0.0);
    assert_eq!(jf[2].play_method, "Transcode");
    assert_eq!(jf[2].hw_accel, "audio-only");
    assert!(jf[2].is_video_direct);
    assert!(!jf[2].is_audio_direct);

    // 4. No-TI Transcode: raw Audio with HEVC -> keeps video
    assert_eq!(jf[3].item_type, "Audio");
    assert_eq!(jf[3].video_codec, "HEVC");
    assert_eq!(jf[3].video_resolution, "1080p FHD");
    assert_eq!(jf[3].play_method, "Transcode");
    assert!(!jf[3].is_video_direct);
    assert_ne!(jf[3].hw_accel, "audio-only");

    // Plex empty-codec streamType == 1 on track clears cover-art resolution
    let plex = fetch_plex_live_sessions("Plex", &base_url, "tok", None)
        .await
        .unwrap();
    assert_eq!(plex.len(), 1);
    assert_eq!(plex[0].item_type, "Audio");
    assert_eq!(plex[0].video_codec, "");
    assert_eq!(plex[0].video_resolution, "");
    assert_eq!(plex[0].video_range, "");

    // Jellyfin history import (summary_sync)
    {
        let conn = af_db::get_conn().unwrap();
        let api_key = af_db::encrypt_key("r9-summary-key").unwrap();
        conn.execute(
            "INSERT INTO streaming_servers (provider, name, url, api_key, enabled, server_id) VALUES ('jellyfin', 'Jellyfin R9', ?1, ?2, 1, 'srv-jf-r9')",
            params![base_url, api_key],
        )
        .unwrap();
    }
    let outcome = sync_jellyfin_watch_history().await.unwrap();
    assert_eq!(outcome.imported, 4);
    {
        let conn = af_db::get_conn().unwrap();
        let hist = |item_id: &str| -> (String, String, i64) {
            conn.query_row(
                "SELECT video_codec, video_resolution, bitrate_bps FROM streaming_history WHERE provenance = 'item_summary' AND item_id = ?1",
                params![item_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap()
        };
        // 1. Movie with sole mjpeg stream keeps MJPEG, resolution & bitrate
        assert_eq!(
            hist("hist-mjpeg-movie"),
            ("MJPEG".into(), "720p HD".into(), 8_000_000)
        );
        // 2. Audio with mjpeg + Width/Height 600 persists empty codec and no resolution
        assert_eq!(hist("hist-audio-cover"), ("".into(), "".into(), 0));
        // 3. Movie with mjpeg poster before HEVC persists HEVC and 1080p FHD
        assert_eq!(
            hist("hist-movie-poster-hevc"),
            ("HEVC".into(), "1080p FHD".into(), 12_000_000)
        );
        // 4. Empty-type item with sole mjpeg stream clears codec and resolution
        assert_eq!(hist("hist-empty-mjpeg"), ("".into(), "".into(), 0));
    }

    handle.abort();
    let _ = std::fs::remove_dir_all(db_path.parent().unwrap());
}

#[tokio::test]
async fn jellyfin_connection_and_dashboard_report_library_counts_including_collections() {
    let _guard = TEST_STREAMING_DB_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let path = init_isolated_streaming_db("jellyfin_library_counts");

    let router = axum::Router::new()
        .route(
            "/System/Info",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "Id": "jf-lib-001",
                    "ServerName": "Home Jellyfin",
                    "Version": "10.11.4",
                    "OperatingSystem": "Linux"
                }))
            }),
        )
        .route(
            "/System/Info/Public",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "Id": "jf-lib-001",
                    "ServerName": "Home Jellyfin",
                    "Version": "10.11.4"
                }))
            }),
        )
        .route(
            "/Items/Counts",
            axum::routing::get(|| async {
                Json(serde_json::json!({
                    "MovieCount": 441,
                    "SeriesCount": 178,
                    "EpisodeCount": 6506,
                    "SongCount": null,
                    "BoxSetCount": 58
                }))
            }),
        )
        .route(
            "/Sessions",
            axum::routing::get(|| async { Json(serde_json::json!([])) }),
        )
        .route(
            "/ScheduledTasks",
            axum::routing::get(|| async {
                Json(serde_json::json!([
                    {
                        "Id": "task-clean",
                        "Key": "CleanCache",
                        "Name": "Clean Cache Directory",
                        "Category": "Maintenance",
                        "Description": "Deletes cache files no longer needed.",
                        "State": "Idle",
                        "CurrentProgressPercentage": null,
                        "IsHidden": false
                    },
                    {
                        "Id": "task-trickplay",
                        "Key": "RefreshTrickplayImages",
                        "Name": "Generate Trickplay Images",
                        "Category": "Library",
                        "Description": "Generates trickplay images for videos in the library.",
                        "State": "Running",
                        "CurrentProgressPercentage": 84.0,
                        "IsHidden": false,
                        "LastExecutionResult": {
                            "StartTimeUtc": "2026-12-03T04:00:00Z",
                            "EndTimeUtc": "2026-12-03T04:15:00Z",
                            "Status": "Completed",
                            "ErrorMessage": null
                        }
                    },
                    {
                        "Id": "task-hidden",
                        "Key": "HiddenInternal",
                        "Name": "Hidden Task",
                        "Category": "Maintenance",
                        "State": "Idle",
                        "IsHidden": true
                    }
                ]))
            }),
        )
        .route(
            "/ScheduledTasks/Running/:taskId",
            axum::routing::post(|| async { StatusCode::NO_CONTENT })
                .delete(|| async { StatusCode::NO_CONTENT }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let status = test_jellyfin_connection(&url, "jf-lib-secret")
        .await
        .expect("jellyfin connection with library counts");
    assert_eq!(status.status, "connected");
    assert_eq!(status.library_counts.movies, 441);
    assert_eq!(status.library_counts.series, 178);
    assert_eq!(status.library_counts.episodes, 6506);
    assert_eq!(status.library_counts.audio, 0);
    assert_eq!(status.library_counts.collections, 58);

    {
        let conn = af_db::get_conn().unwrap();
        let enc_key = af_db::encrypt_key("jf-lib-secret").unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO streaming_servers (provider, name, url, api_key, server_id, enabled) VALUES ('jellyfin', 'Home Jellyfin', ?1, ?2, 'jf-lib-001', 1)",
            params![url, enc_key],
        )
        .unwrap();
    }

    let dash = build_streaming_dashboard("30", "all", "all", true).await;
    let jf = dash
        .servers
        .iter()
        .find(|s| s.provider == "jellyfin")
        .expect("jellyfin server in dashboard");
    assert_eq!(jf.status, "connected");
    assert_eq!(jf.library_counts.movies, 441);
    assert_eq!(jf.library_counts.series, 178);
    assert_eq!(jf.library_counts.episodes, 6506);
    assert_eq!(jf.library_counts.audio, 0);
    assert_eq!(jf.library_counts.collections, 58);

    // Scheduled tasks exclude hidden tasks and sort running trickplay first
    assert_eq!(dash.scheduled_tasks.len(), 2);
    assert_eq!(dash.scheduled_tasks[0].id, "task-trickplay");
    assert_eq!(dash.scheduled_tasks[0].key, "RefreshTrickplayImages");
    assert_eq!(dash.scheduled_tasks[0].state, "Running");
    assert_eq!(dash.scheduled_tasks[0].current_progress_pct, Some(84.0));
    assert_eq!(dash.scheduled_tasks[1].id, "task-clean");
    assert_eq!(dash.scheduled_tasks[1].state, "Idle");

    // Admin can start and stop scheduled tasks via the handler
    let admin = AuthUser {
        user_id: 1,
        username: "admin".into(),
        role: "admin".into(),
        jti: "fixture-admin".into(),
        plugin_id: None,
        plugin_scopes: vec![],
    };
    let stop_resp = crate::streaming_ext::control_streaming_scheduled_task(
        Extension(admin.clone()),
        HeaderMap::new(),
        Path("task-trickplay".to_string()),
        Json(crate::streaming_ext::ScheduledTaskCommandReq {
            provider: "jellyfin".to_string(),
            action: "stop".to_string(),
        }),
    )
    .await;
    assert_eq!(stop_resp.status(), StatusCode::OK);
    let start_resp = crate::streaming_ext::control_streaming_scheduled_task(
        Extension(admin),
        HeaderMap::new(),
        Path("task-trickplay".to_string()),
        Json(crate::streaming_ext::ScheduledTaskCommandReq {
            provider: "jellyfin".to_string(),
            action: "start".to_string(),
        }),
    )
    .await;
    assert_eq!(start_resp.status(), StatusCode::OK);

    server.abort();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
